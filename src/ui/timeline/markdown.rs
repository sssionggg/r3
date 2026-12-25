#![forbid(unsafe_code)]


use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use rune::{
    Color, El, Span, TextHighlight, Tx, col, el, icon,
    row, text,
};
use rune_kit::markdown::{Dialect, TableShrink};
use rune_kit::search::Fold;
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{
    Case, Highlight, Kit, Markdown, MarkdownStyle, Placement, ScrollBar,
};

use super::density::markdown_style;
use crate::custom::fences::{find_changes, mentions_change};
use crate::ui::custom::{card::change_card, memo};
use crate::app::{AppState, thread_find_word_key};
use crate::protocol::{
    ChatAttachmentSummary, format_byte_size, local_utc_offset_secs,
    parse_iso8601_utc_secs,
};
use crate::ui::theme::{
    FastHasher, ICON_CHECK, ICON_COPY, ICON_FILE, ICON_IMAGE, ICON_PLAY, ICON_WRAP_TEXT,
    SCROLL_FADE, h_hairline, icon_tile, icon_tooltip, is_dark, meta_font, meta_medium_font,
    mono_small, mono_tiny,
};


pub(super) const SYNTAX_SPAN_CACHE_LIMIT: usize = 1024;

/// Plain text and Markdown fold case the same way, so both mark the same words.
fn find_case() -> Case {
    Case::Folded(Fold::default())
}

/// Formats an ISO-8601 timestamp into Electron's compact local clock time (`2:02 AM`),
/// returning `"Just now"` for optimistic local `"now"` messages.
pub(crate) fn format_message_clock_time(ts: &str) -> String {
    let trimmed = ts.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.eq_ignore_ascii_case("now") || trimmed.eq_ignore_ascii_case("just now") {
        return "Just now".to_owned();
    }
    let Some(utc_secs) = parse_iso8601_utc_secs(trimmed) else {
        return trimmed.to_owned();
    };
    let local_secs = utc_secs + local_utc_offset_secs();
    let day_secs = local_secs.rem_euclid(86_400);
    let hour24 = (day_secs / 3600) as u32;
    let minute = ((day_secs % 3600) / 60) as u32;
    let (hour12, ampm) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        _ => (hour24 - 12, "PM"),
    };
    format!("{hour12}:{minute:02} {ampm}")
}

#[inline]
pub(super) fn fnv1a_str(s: &str) -> u64 {
    let mut h = FastHasher::new();
    h.write(s.as_bytes());
    h.finish()
}

type SpanCacheKey = (bool, u64, u64, usize);

struct SpanCache {
    tick: u64,
    entries: HashMap<SpanCacheKey, (u64, Vec<Span>)>,
}

impl SpanCache {
    fn new() -> Self {
        Self {
            tick: 0,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &SpanCacheKey) -> Option<Vec<Span>> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.0 = tick;
        Some(entry.1.clone())
    }

    fn insert(&mut self, key: SpanCacheKey, spans: Vec<Span>) {
        if self.entries.len() >= SYNTAX_SPAN_CACHE_LIMIT {
            // Evict the oldest 25% of entries instead of wiping the entire cache.
            let evict = (SYNTAX_SPAN_CACHE_LIMIT / 4).max(1);
            let mut ages: Vec<(SpanCacheKey, u64)> =
                self.entries.iter().map(|(k, (t, _))| (*k, *t)).collect();
            let mid = evict.min(ages.len().saturating_sub(1));
            ages.select_nth_unstable_by_key(mid, |(_, t)| *t);
            for (k, _) in ages.into_iter().take(evict) {
                self.entries.remove(&k);
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(key, (self.tick, spans));
    }
}

struct StreamSpanCache {
    dark: bool,
    lang_hash: u64,
    prefix_len: usize,
    prefix_hash: u64,
    spans: Vec<Span>,
}

/// Deterministic highlight prefix length for an unclosed streaming code fence:
/// - up to 2 KB: highlights up to the last completed newline (1 re-highlight per line instead of per token)
/// - 2..8 KB: buckets on 512-byte boundaries
/// - above 8 KB: buckets on 1024-byte boundaries
///
/// Pure function of `code` so `RUNE_VERIFY_MEMO=1` always observes identical output for identical input.
fn streaming_highlight_prefix_len(code: &str) -> usize {
    let cap = if code.len() > 8192 {
        code.len() & !1023
    } else if code.len() > 2048 {
        code.len() & !511
    } else {
        code.len()
    };
    let mut boundary = cap.min(code.len());
    while boundary > 0 && !code.is_char_boundary(boundary) {
        boundary -= 1;
    }
    code[..boundary].rfind('\n').map_or(0, |idx| idx + 1)
}

pub(super) fn cached_highlight_spans(
    dark: bool,
    language: &str,
    code: &str,
    code_hash: u64,
    cacheable: bool,
    k: &Kit,
) -> Vec<Span> {
    thread_local! {
        static SYNTAX_THEMES: RefCell<(Option<SyntaxTheme>, Option<SyntaxTheme>)> =
            const { RefCell::new((None, None)) };
        static SPAN_CACHE: RefCell<SpanCache> = RefCell::new(SpanCache::new());
        static STREAM_CACHE: RefCell<Option<StreamSpanCache>> = const { RefCell::new(None) };
    }
    let lang_hash = fnv1a_str(language);
    if !cacheable {
        let prefix_len = streaming_highlight_prefix_len(code);
        if prefix_len == 0 {
            return Vec::new();
        }
        let prefix = &code[..prefix_len];
        let prefix_hash = fnv1a_str(prefix);
        if let Some(hit) = STREAM_CACHE.with(|c| {
            let guard = c.borrow();
            let entry = guard.as_ref()?;
            (entry.dark == dark
                && entry.lang_hash == lang_hash
                && entry.prefix_len == prefix_len
                && entry.prefix_hash == prefix_hash)
                .then(|| entry.spans.clone())
        }) {
            return hit;
        }
        let lang_hint = (!language.is_empty()).then_some(language);
        let hl = Highlighter::builtin().highlight(lang_hint, prefix);
        let spans = SYNTAX_THEMES.with(|themes| {
            let mut slot = themes.borrow_mut();
            let theme = if dark {
                slot.0.get_or_insert_with(|| SyntaxTheme::from_kit(k))
            } else {
                slot.1.get_or_insert_with(|| SyntaxTheme::from_kit(k))
            };
            theme.spans(&hl, 0)
        });
        STREAM_CACHE.with(|c| {
            *c.borrow_mut() = Some(StreamSpanCache {
                dark,
                lang_hash,
                prefix_len,
                prefix_hash,
                spans: spans.clone(),
            });
        });
        return spans;
    }

    let cache_key = (dark, lang_hash, code_hash, code.len());
    if let Some(hit) = SPAN_CACHE.with(|c| c.borrow_mut().get(&cache_key)) {
        return hit;
    }
    let lang_hint = (!language.is_empty()).then_some(language);
    let hl = Highlighter::builtin().highlight(lang_hint, code);
    let spans = SYNTAX_THEMES.with(|themes| {
        let mut slot = themes.borrow_mut();
        let theme = if dark {
            slot.0.get_or_insert_with(|| SyntaxTheme::from_kit(k))
        } else {
            slot.1.get_or_insert_with(|| SyntaxTheme::from_kit(k))
        };
        theme.spans(&hl, 0)
    });
    SPAN_CACHE.with(|c| c.borrow_mut().insert(cache_key, spans.clone()));
    spans
}

/// Who wrote a message, which decides how its Markdown reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MessageAuthor {
    /// A line break the user typed is one the user meant.
    User,
    Assistant { streaming: bool },
}

impl MessageAuthor {
    fn dialect(self) -> Dialect {
        Dialect::new().hard_breaks(self == Self::User)
    }
}

/// The open find query for one timeline item, and whether that item is the current match.
#[derive(Clone, Copy, Hash)]
pub(super) struct FindTerm<'a> {
    pub(super) query: &'a str,
    pub(super) current: bool,
    item_id: &'a str,
    dialect: Dialect,
}

impl<'a> FindTerm<'a> {
    pub(super) fn for_item(s: &'a AppState, item_id: &'a str) -> Option<Self> {
        let query = s.thread_find_query.text.trim();
        (s.thread_find_open && !query.is_empty()).then(|| FindTerm {
            query,
            current: s.thread_find_active_item.as_deref() == Some(item_id),
            item_id,
            dialect: Dialect::new(),
        })
    }

    /// Reads the message the way it is drawn, so that both agree on where a match is.
    pub(super) fn by(mut self, author: MessageAuthor) -> Self {
        self.dialect = author.dialect();
        self
    }

    fn word_key(&self) -> String {
        thread_find_word_key(self.item_id)
    }

    /// Whether any word a reader can see in this Markdown message matches.
    pub(super) fn is_in_message(&self, src: &str) -> bool {
        !rune_kit::markdown::find_with(src, self.query, find_case(), self.dialect).is_empty()
    }

    pub(super) fn is_in_text(&self, src: &str) -> bool {
        Fold::default().contains(src, self.query)
    }

    /// Marks for a Markdown view of `src`. `keyed` gives the first one the key that stepping
    /// between matches scrolls to.
    fn in_markdown(&self, src: &str, keyed: bool) -> Vec<(Vec<Range<usize>>, Highlight)> {
        rune_kit::markdown::find_with(src, self.query, find_case(), self.dialect)
            .into_iter()
            .enumerate()
            .map(|(i, ranges)| {
                let mark = Highlight::new().current_match(self.current);
                (ranges, if keyed && i == 0 { mark.key(self.word_key()) } else { mark })
            })
            .collect()
    }

    /// [`Self::in_markdown`] for plain text.
    pub(super) fn in_text(&self, src: &str, keyed: bool, k: &Kit) -> Vec<TextHighlight> {
        Fold::default()
            .find(src, self.query)
            .into_iter()
            .enumerate()
            .map(|(i, range)| {
                let mark = k.find_highlight(range, self.current);
                if keyed && i == 0 { mark.key(self.word_key()) } else { mark }
            })
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MarkdownSegment {
    Prose(String),
    CodeBlock {
        /// All of the line that opens it, after its marks.
        info: String,
        language: String,
        title: Option<String>,
        code: String,
        closed: bool,
    },
}

pub(super) fn extract_fence_title(meta: &str) -> Option<String> {
    for prefix in ["title=", "file=", "filename="] {
        if let Some(pos) = meta.find(prefix) {
            let rest = &meta[pos + prefix.len()..];
            if let Some(quoted) = rest.strip_prefix('"') {
                if let Some(end) = quoted.find('"') {
                    let v = quoted[..end].trim();
                    if !v.is_empty() {
                        return Some(v.to_owned());
                    }
                }
            } else if let Some(quoted) = rest.strip_prefix('\'') {
                if let Some(end) = quoted.find('\'') {
                    let v = quoted[..end].trim();
                    if !v.is_empty() {
                        return Some(v.to_owned());
                    }
                }
            } else {
                let v = rest.split_whitespace().next().unwrap_or("").trim();
                if !v.is_empty() {
                    return Some(v.to_owned());
                }
            }
        }
    }
    None
}

pub(crate) fn is_shell_language(lang: &str) -> bool {
    matches!(
        lang.to_ascii_lowercase().as_str(),
        "sh" | "bash" | "zsh" | "fish" | "shell" | "powershell" | "pwsh"
    )
}

pub(super) fn has_unsafe_terminal_control_chars(code: &str) -> bool {
    code.chars().any(|ch| {
        (ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t')
            || matches!(
                ch,
                '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
            )
    })
}

/// Splits Markdown into alternating prose segments (rendered by `rune_kit::Markdown`) and
/// fenced code blocks (rendered with T3 Code's header bar: language / `$_` icon, line wrap
/// toggle, Run in terminal, and Copy).
pub(crate) fn split_markdown_fences(src: &str) -> Vec<MarkdownSegment> {
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut lines = src.split_inclusive('\n').peekable();

    while let Some(line) = lines.next() {
        let trimmed_start = line.trim_start_matches(' ');
        let indent = line.len() - trimmed_start.len();
        let fence_byte = trimmed_start.as_bytes().first().copied();
        if indent <= 3 && matches!(fence_byte, Some(b'`' | b'~')) {
            let fc = fence_byte.unwrap() as char;
            let fence_len = trimmed_start.bytes().take_while(|&b| b == fc as u8).count();
            let rest_of_open = trimmed_start[fence_len..].trim_end_matches(['\r', '\n']);
            // Backtick info strings cannot contain backticks per CommonMark.
            if fence_len >= 3 && (fc != '`' || !rest_of_open.contains('`')) {
                if !prose.trim().is_empty() {
                    out.push(MarkdownSegment::Prose(std::mem::take(&mut prose)));
                } else {
                    prose.clear();
                }

                let info = rest_of_open.trim();
                let mut parts = info.splitn(2, char::is_whitespace);
                let language = parts.next().unwrap_or("").trim().to_owned();
                let meta = parts.next().unwrap_or("").trim();
                let title = extract_fence_title(meta);

                let mut code = String::new();
                let mut closed = false;
                for inner in lines.by_ref() {
                    let t = inner.trim_start_matches(' ');
                    let in_indent = inner.len() - t.len();
                    let close_len = t.bytes().take_while(|&b| b == fc as u8).count();
                    if in_indent <= 3
                        && close_len >= fence_len
                        && t[close_len..].trim().is_empty()
                    {
                        closed = true;
                        break;
                    }
                    // The code is indented as far as its fence is; that part isn't the code's own.
                    code.push_str(&inner[in_indent.min(indent)..]);
                }

                out.push(MarkdownSegment::CodeBlock {
                    info: info.to_owned(),
                    language,
                    title,
                    code,
                    closed,
                });
                continue;
            }
        }
        prose.push_str(line);
    }

    if !prose.trim().is_empty() || out.is_empty() {
        out.push(MarkdownSegment::Prose(prose));
    }
    out
}

pub(super) struct CodeBlockProps<'a> {
    pub owner: Option<&'a str>,
    pub block_key: &'a str,
    pub language: &'a str,
    pub title: Option<&'a str>,
    pub code: &'a str,
    pub closed: bool,
    pub streaming: bool,
    pub find: Option<FindTerm<'a>>,
    /// Whether the block's first match is the one stepping between matches scrolls to.
    pub find_keyed: bool,
}

pub(super) fn render_markdown_code_block(
    s: &AppState,
    props: CodeBlockProps<'_>,
    k: &Kit,
) -> El {
    let CodeBlockProps {
        owner,
        block_key,
        language,
        title,
        code,
        closed,
        streaming,
        find,
        find_keyed,
    } = props;
    let dark = is_dark(k);
    let wrapped = s.is_code_block_wrapped(block_key);
    let copied = s.copied_code_block.as_deref() == Some(block_key);
    let target = owner.and_then(|id| s.terminal_command_cwd(id).map(|cwd| (id, cwd)));

    let display_code = code.strip_suffix('\n').unwrap_or(code);
    let trimmed_cmd = display_code.trim();
    let is_shell = is_shell_language(language);
    let can_run = target.is_some()
        && !streaming
        && closed
        && is_shell
        && !trimmed_cmd.is_empty()
        && !trimmed_cmd.ends_with('\\')
        && !has_unsafe_terminal_control_chars(display_code);

    let unclosed_streaming = streaming && !closed;
    let code_hash = fnv1a_str(display_code);
    let mut hasher = FastHasher::new();
    (dark, s.persisted.compact_chat, unclosed_streaming).hash(&mut hasher);
    language.hash(&mut hasher);
    title.hash(&mut hasher);
    code_hash.hash(&mut hasher);
    display_code.len().hash(&mut hasher);
    wrapped.hash(&mut hasher);
    copied.hash(&mut hasher);
    target.hash(&mut hasher);
    can_run.hash(&mut hasher);
    (find, find_keyed).hash(&mut hasher);
    let version = hasher.finish();

    memo(format!("codeblock/{block_key}"), version, || {
        let c = &k.c;
        let copy_payload = display_code.to_owned();

        // Header leading label: emerald `$_` badge for shell blocks (matching T3 Code), or title/language.
        let leading = if let Some(t) = title {
            row()
                .gap(6.0)
                .center_y()
                .shrink()
                .child(icon(&ICON_FILE, 12.0).color(c.text_faint))
                .child(
                    text(t.to_owned())
                        .font(mono_small(k))
                        .color(c.text_muted)
                        .truncate()
                        .shrink(),
                )
        } else if is_shell {
            let shell_green = c.success.fg;
            row()
                .h(18.0)
                .px(5.0)
                .radius(k.radius.xs)
                .center()
                .shrink_by(0.0)
                .fill(shell_green.alpha(0.10))
                .child(text("$_").font(mono_tiny(k)).color(shell_green.alpha(0.85)))
        } else {
            let label = if language.is_empty() {
                "text"
            } else {
                language
            };
            text(label.to_owned())
                .font(mono_small(k))
                .color(c.text_faint)
        };

        let wrap_key = block_key.to_owned();
        let wrap_label = if wrapped {
            "Disable word wrap"
        } else {
            "Toggle word wrap"
        };
        let wrap_btn = icon_tooltip(
            icon_tile(
                24.0,
                6.0,
                wrap_label,
                &ICON_WRAP_TEXT,
                13.0,
                if wrapped { c.text_strong } else { c.icon_muted },
                k,
            )
            .a11y_selected(wrapped)
            .on_press(move |s: &mut AppState| s.toggle_code_block_wrap(&wrap_key)),
            format!("cb-wrap/{block_key}"),
            wrap_label,
            None,
            Placement::Top,
        );

        let mut actions = row().gap(2.0).center_y().shrink_by(0.0).child(wrap_btn);

        if let Some((owner, cwd)) = target.filter(|_| can_run) {
            let owner = owner.to_owned();
            let cwd = cwd.to_owned();
            let cmd_to_run = trimmed_cmd.to_owned();
            actions = actions.child(icon_tooltip(
                icon_tile(24.0, 6.0, "Run in terminal", &ICON_PLAY, 12.5, c.icon_muted, k)
                    .on_press(move |s: &mut AppState| {
                        s.run_command_in_terminal(&owner, &cwd, &cmd_to_run)
                    }),
                format!("cb-run/{block_key}"),
                "Run in terminal",
                None,
                Placement::Top,
            ));
        }

        let copy_key = block_key.to_owned();
        let copy_label = if copied { "Copied" } else { "Copy code" };
        actions = actions.child(icon_tooltip(
            icon_tile(
                24.0,
                6.0,
                copy_label,
                if copied { &ICON_CHECK } else { &ICON_COPY },
                13.0,
                if copied { c.success.fg } else { c.icon_muted },
                k,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(copy_payload.clone());
                s.mark_code_block_copied(copy_key.clone());
            }),
            format!("cb-copy/{block_key}"),
            copy_label,
            None,
            Placement::Top,
        ));

        let header = row()
            .w_full()
            .h(33.0)
            .pl(12.0)
            .pr(5.0)
            .gap(8.0)
            .center_y()
            .child(leading)
            .child(el().grow(1.0))
            .child(actions);

        let spans = cached_highlight_spans(
            dark,
            language,
            display_code,
            code_hash,
            !(streaming && !closed),
            k,
        );

        let mut code_text = text(display_code.to_owned())
            .font(k.ty.mono)
            .color(c.text_base)
            .spans(spans)
            .text_highlights(
                find.map(|f| f.in_text(display_code, find_keyed, k)).unwrap_or_default(),
            )
            .selectable(true);
        if wrapped {
            code_text = code_text.w_full().min_w(0.0).wrap_anywhere();
        }

        let code_body = if wrapped {
            col()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(10.0)
                .child(code_text)
        } else {
            ScrollBar::scroll_bar_styled(
                row()
                    .key("code-scroll")
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .pt(10.0)
                    .pb(14.0)
                    .scroll_x()
                    .scroll_edge_fade(SCROLL_FADE)
                    .child(code_text),
                crate::ui::theme::horizontal_scrollbar_style(k),
            )
        };

        col()
            .w_full()
            .min_w(0.0)
            .my(if s.persisted.compact_chat { 4.0 } else { 8.0 })
            .radius(k.radius.lg)
            .clip_rounded(k.radius.lg)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(header)
            .child(h_hairline(k))
            .child(code_body)
    })
}

fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

/// Normalizes a Markdown image destination (`![alt](src)`) into a path suitable for the server's
/// `assets.createUrl` (`_tag: "media-file"`), returning `None` for external/non-file schemes.
pub(crate) fn normalize_markdown_image_path(src: &str) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let without_suffix = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if without_suffix.is_empty() {
        return None;
    }
    let lower = without_suffix.to_ascii_lowercase();
    if let Some(rest) = without_suffix
        .strip_prefix("file://localhost/")
        .or_else(|| without_suffix.strip_prefix("FILE://localhost/"))
    {
        let decoded = percent_decode_path(rest);
        return Some(format!("/{decoded}"));
    }
    if let Some(rest) = without_suffix
        .strip_prefix("file://")
        .or_else(|| without_suffix.strip_prefix("FILE://"))
    {
        let decoded = percent_decode_path(rest);
        return (!decoded.is_empty()).then_some(decoded);
    }
    // Skip URLs with explicit schemes (`https://`, `http://`, `data:`, `mailto:`, etc.),
    // while keeping Windows drive paths (`C:\...` or `C:/...`).
    if let Some(colon) = lower.find(':') {
        let is_windows_drive = colon == 1
            && lower.as_bytes()[0].is_ascii_alphabetic()
            && matches!(without_suffix.as_bytes().get(2), Some(b'/' | b'\\'));
        if !is_windows_drive {
            return None;
        }
    }
    let decoded = if without_suffix.contains('%') {
        percent_decode_path(without_suffix)
    } else {
        without_suffix.to_owned()
    };
    (!decoded.is_empty()).then_some(decoded)
}

/// Extracts unique Markdown image destinations (`![alt](dest)`) outside fenced code blocks and
/// inline code spans.
pub(crate) fn extract_markdown_image_sources(body: &str) -> Vec<String> {
    if !body.contains("![") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for seg in split_markdown_fences(body) {
        let MarkdownSegment::Prose(prose) = seg else {
            continue;
        };
        let bytes = prose.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // Skip inline code spans (`` `...` ``).
            if bytes[i] == b'`' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let ticks = i - start;
                let mut found_end = false;
                while i < bytes.len() {
                    if bytes[i] == b'`' {
                        let cstart = i;
                        while i < bytes.len() && bytes[i] == b'`' {
                            i += 1;
                        }
                        if i - cstart == ticks {
                            found_end = true;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                if !found_end {
                    break;
                }
                continue;
            }
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                // Scan balanced `[alt]` text.
                let mut j = i + 2;
                let mut bracket_depth = 1usize;
                while j < bytes.len() && bracket_depth > 0 {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    match bytes[j] {
                        b'[' => bracket_depth += 1,
                        b']' => bracket_depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                if bracket_depth == 0 && j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let dest: Option<(&str, usize)> = if j < bytes.len() && bytes[j] == b'<' {
                        let start = j + 1;
                        let mut k = start;
                        while k < bytes.len() && bytes[k] != b'>' && bytes[k] != b'\n' {
                            if bytes[k] == b'\\' && k + 1 < bytes.len() {
                                k += 2;
                            } else {
                                k += 1;
                            }
                        }
                        if k < bytes.len() && bytes[k] == b'>' {
                            let dest_str = &prose[start..k];
                            k += 1;
                            while k < bytes.len() && bytes[k] != b')' && bytes[k] != b'\n' {
                                k += 1;
                            }
                            (k < bytes.len() && bytes[k] == b')').then_some((dest_str, k + 1))
                        } else {
                            None
                        }
                    } else {
                        let start = j;
                        let mut k = start;
                        let mut paren_depth = 0usize;
                        while k < bytes.len() {
                            if bytes[k] == b'\\' && k + 1 < bytes.len() {
                                k += 2;
                                continue;
                            }
                            if bytes[k].is_ascii_whitespace() {
                                break;
                            }
                            match bytes[k] {
                                b'(' => paren_depth += 1,
                                b')' => {
                                    if paren_depth == 0 {
                                        break;
                                    }
                                    paren_depth -= 1;
                                }
                                _ => {}
                            }
                            k += 1;
                        }
                        let dest_str = &prose[start..k];
                        let mut end = k;
                        while end < bytes.len() && bytes[end] != b')' && bytes[end] != b'\n' {
                            end += 1;
                        }
                        (!dest_str.is_empty() && end < bytes.len() && bytes[end] == b')')
                            .then_some((dest_str, end + 1))
                    };
                    if let Some((raw, next_i)) = dest {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                            out.push(trimmed.to_owned());
                        }
                        i = next_i;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    out
}

/// The picture a message of thread `owner` shows. Pictures are kept by the thread they are from.
fn lookup_markdown_image(
    s: &AppState,
    owner: Option<&str>,
    raw_src: &str,
) -> Option<(String, rune::Image)> {
    let tid = owner.or(s.selected_thread.as_deref()).unwrap_or("");
    if let Some(norm) = normalize_markdown_image_path(raw_src) {
        let key = AppState::media_preview_key(tid, &norm);
        if let Some(img) = s.attachment_previews.get(&key) {
            return Some((key, img.clone()));
        }
    }
    s.attachment_previews
        .get(raw_src)
        .map(|img| (raw_src.to_owned(), img.clone()))
}

fn markdown_images_version(s: &AppState, owner: Option<&str>, src: &str) -> u64 {
    if !src.contains("![") {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for raw_src in extract_markdown_image_sources(src) {
        raw_src.hash(&mut h);
        if let Some((key, img)) = lookup_markdown_image(s, owner, &raw_src) {
            true.hash(&mut h);
            key.hash(&mut h);
            img.is_ready().hash(&mut h);
            img.error().is_some().hash(&mut h);
            img.size().hash(&mut h);
        } else {
            false.hash(&mut h);
        }
    }
    h.finish()
}

fn markdown_thread_links_version(s: &AppState, src: &str) -> u64 {
    if !src.contains("<t3-thread://") {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let _ = crate::protocol::relabel_thread_autolinks(src, |link| {
        let label = s.resolve_thread_link_label(link);
        label.hash(&mut h);
        label
    });
    h.finish()
}

fn style_fixed_width(node: &El) -> Option<f32> {
    node.style.size().width.into_raw().resolve_to_option(None)
}

fn style_pad_x(node: &El) -> f32 {
    let pad = node.style.padding();
    let l = pad.left.into_raw().resolve_to_option(None).unwrap_or(0.0);
    let r = pad.right.into_raw().resolve_to_option(None).unwrap_or(0.0);
    l + r
}

/// Shared Markdown style with horizontal scrolling and bottom scrollbars enabled for wide tables
/// (and fenced code blocks outside the chat splitter).
pub(crate) fn scroll_wide_markdown_style(text_w: f32, k: &Kit) -> MarkdownStyle {
    MarkdownStyle::from_kit(k)
        .text_width(text_w)
        .table_shrink(TableShrink::WidestFirst)
        .code_scroll_bar(crate::ui::theme::horizontal_scrollbar_style(k))
}

/// Attaches an Electron-style always-visible bottom horizontal scrollbar to every wide Markdown
/// table viewport (`role == "table"` -> `"scroll"` child) produced by `rune_kit::Markdown` with
/// `.scroll_wide(true)` and `MarkdownStyle::text_width(...)`.
///
/// Overflowing tables receive `10pt` bottom padding inside their scroll viewport so the `6pt`
/// horizontal pill sits cleanly beneath the last row without touching cell text or descenders;
/// fitting tables take `0pt` extra height and automatically hide the bar.
pub(crate) fn attach_wide_table_scroll_bars(node: &mut El, avail_w: f32, k: &Kit) {
    if node.memo_children().is_some() {
        node.expand_memo();
    }
    let next_w = (avail_w - style_pad_x(node)).max(0.0);
    if node.role.name() == Some("table")
        && let Some(pos) = node
            .children
            .iter()
            .position(|ch| ch.key.as_deref() == Some("scroll"))
    {
        let mut viewport = std::mem::replace(&mut node.children[pos], el());
        let overflows = viewport
            .children
            .first()
            .and_then(style_fixed_width)
            .is_some_and(|rows_w| rows_w > next_w + 0.5);
        if overflows {
            viewport = viewport.pb(10.0);
        }
        node.children[pos] = ScrollBar::scroll_bar_styled(
            viewport,
            crate::ui::theme::horizontal_scrollbar_style(k),
        );
        return;
    }
    for child in &mut node.children {
        attach_wide_table_scroll_bars(child, next_w, k);
    }
}

/// Builds a non-chat Markdown block (PR/issue descriptions, comments, automation cards) with
/// horizontal scrolling and bottom scrollbars for wide tables and code blocks.
pub(crate) fn build_scroll_wide_markdown(markdown: Markdown, src: &str, text_w: f32, k: &Kit) -> El {
    let w = text_w.round().max(120.0);
    let mut built = markdown
        .scroll_wide(true)
        .style(scroll_wide_markdown_style(w, k))
        .build(k);
    if src.contains('|') {
        attach_wide_table_scroll_bars(&mut built, w, k);
    }
    built
}

/// Markdown at the conversation's text size and spacing, with inline server/workspace images
/// wired to `AppState::attachment_previews` and click-to-zoom lightbox.
pub(super) fn chat_markdown(
    s: &AppState,
    owner: Option<&str>,
    src: &str,
    text_w: f32,
    k: &Kit,
) -> Markdown {
    let rendered_src = if src.contains("<t3-thread://") {
        crate::protocol::relabel_thread_autolinks(src, |link| s.resolve_thread_link_label(link))
    } else {
        src.to_owned()
    };
    let mut markdown = Markdown::new(rendered_src)
        .selectable(true)
        .scroll_wide(true)
        .style(markdown_style(s, text_w, k));
    if src.contains("![") {
        let mut resolved: HashMap<String, (String, rune::Image)> = HashMap::new();
        for raw_src in extract_markdown_image_sources(src) {
            if let Some(hit) = lookup_markdown_image(s, owner, &raw_src) {
                resolved.insert(raw_src, hit);
            }
        }
        if !resolved.is_empty() {
            let lookup = Rc::new(resolved);
            let lookup_for_img = Rc::clone(&lookup);
            let lookup_for_frame = Rc::clone(&lookup);
            let border_col = k.c.border_weak;
            markdown = markdown
                .images(move |img_src| lookup_for_img.get(img_src).map(|(_, img)| img.clone()))
                .image_frame(move |el, frame| {
                    let mut framed = el.radius(8.0).border(1.0, border_col);
                    if let Some([pw, ph]) = frame.image.size()
                        && pw > 0
                        && ph > 0
                    {
                        // Cap inline height to ~480pt (matching Electron's `max-h-[30rem]`)
                        // while preserving natural aspect ratio.
                        let (wf, hf) = (pw as f32, ph as f32);
                        let max_w = wf.min(640.0).min(480.0 * (wf / hf));
                        framed = framed.max_w(max_w);
                    }
                    if let Some((cache_key, _)) = lookup_for_frame.get(frame.src) {
                        let open_key = cache_key.clone();
                        let open_title = if !frame.alt.trim().is_empty() {
                            frame.alt.trim().to_owned()
                        } else {
                            std::path::Path::new(frame.src)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("Image")
                                .to_owned()
                        };
                        framed = framed.on_press(move |s: &mut AppState| {
                            s.open_image_lightbox(&open_key, &open_title);
                        });
                    }
                    framed
                });
        }
    }
    markdown
}

/// Rune caches Markdown blocks internally. Attach bottom horizontal scrollbars to wide tables
/// and expose text to the custom style pass before the enclosing message is memoized.
pub(super) fn styled_prose(
    s: &AppState,
    markdown: Markdown,
    has_table: bool,
    text_w: f32,
    k: &Kit,
) -> El {
    fn expose_blocks(el: &mut El) {
        if el.memo_children().is_some() {
            el.expand_memo();
        }
        for child in &mut el.children {
            expose_blocks(child);
        }
    }
    let mut prose = markdown.build(k);
    if has_table {
        attach_wide_table_scroll_bars(&mut prose, text_w, k);
    }
    if s.custom.look.has_rules() {
        expose_blocks(&mut prose);
    }
    prose
}

/// Names a stretch of Markdown.
#[derive(Clone, Copy)]
pub(super) struct MarkdownId<'a> {
    /// The timeline item it is in, which is what Find in thread steps to.
    pub item: &'a str,
    /// What nothing else on screen is called: its code blocks are wrapped and copied by it.
    pub key: &'a str,
}

/// Every message has an owner when its shell is loaded. Only agent replies carry a change ID.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_message_markdown(
    s: &AppState,
    owner: Option<&str>,
    id: MarkdownId<'_>,
    reply: Option<&str>,
    body: &str,
    author: MessageAuthor,
    text_w: f32,
    k: &Kit,
) -> El {
    let streaming = author == MessageAuthor::Assistant { streaming: true };
    let width_px = text_w.round().max(120.0) as u32;
    let width_f = width_px as f32;
    let look = (is_dark(k), s.persisted.compact_chat, width_px);
    let MarkdownId { item, key: msg_id } = id;
    let find = FindTerm::for_item(s, item).map(|f| f.by(author));
    // Stepping to a match scrolls to its first word, so only the first segment with one is keyed.
    let mut unkeyed = find.filter(|f| f.current);
    let mut take_key = |has_match: &dyn Fn(FindTerm<'_>) -> bool| {
        let keyed = unkeyed.is_some_and(has_match);
        if keyed {
            unkeyed = None;
        }
        keyed
    };
    let prose_view = |prose: &str, keyed: bool| {
        chat_markdown(s, owner, prose, width_f, k)
            .dialect(author.dialect())
            .wrap_anywhere(true)
            .highlights(find.map(|f| f.in_markdown(prose, keyed)).unwrap_or_default())
            .on_link_tx(AppState::handle_markdown_link_tx)
            .on_link_hover(AppState::handle_markdown_link_hover)
    };
    let segments = split_markdown_fences(body);
    if segments.len() == 1
        && let MarkdownSegment::Prose(prose) = &segments[0]
    {
        let keyed = take_key(&|f| f.is_in_message(prose));
        let has_table = prose.contains('|');
        if streaming {
            return styled_prose(s, prose_view(prose, keyed).key(format!("md/{msg_id}")), has_table, width_f, k);
        }
        let img_ver = markdown_images_version(s, owner, prose);
        let thr_ver = markdown_thread_links_version(s, prose);
        return memo(
            format!("md/{msg_id}"),
            (look, fnv1a_str(prose), prose.len(), find, keyed, img_ver, thr_ver),
            || styled_prose(s, prose_view(prose, keyed), has_table, width_f, k),
        );
    }

    let total_segs = segments.len();
    let mut stack = col().key(format!("md/{msg_id}")).w_full().min_w(0.0).gap(6.0);
    let mut fence_idx = 0usize;
    let changes = if reply.is_some() && mentions_change(body) {
        find_changes(body)
    } else {
        Vec::new()
    };
    let mut changes_shown = 0usize;
    for (seg_idx, seg) in segments.into_iter().enumerate() {
        let is_last = seg_idx + 1 == total_segs;
        match seg {
            MarkdownSegment::Prose(prose) => {
                if !prose.trim().is_empty() {
                    let keyed = take_key(&|f| f.is_in_message(&prose));
                    let has_table = prose.contains('|');
                    let key = format!("md/{msg_id}/p-{seg_idx}");
                    if streaming && is_last {
                        stack = stack.child(styled_prose(
                            s,
                            prose_view(&prose, keyed).key(key),
                            has_table,
                            width_f,
                            k,
                        ));
                    } else {
                        let img_ver = markdown_images_version(s, owner, &prose);
                        let thr_ver = markdown_thread_links_version(s, &prose);
                        let ver = (look, fnv1a_str(&prose), prose.len(), find, keyed, img_ver, thr_ver);
                        stack = stack.child(memo(key, ver, || {
                            styled_prose(s, prose_view(&prose, keyed), has_table, width_f, k)
                        }));
                    }
                }
            }
            // A change to r3 is a card, which speaks for the source of its panels too.
            MarkdownSegment::CodeBlock { language, .. }
                if !changes.is_empty() && matches!(language.as_str(), "r3-ui" | "r3-panel") =>
            {
                fence_idx += 1;
                if (language == "r3-ui" || changes_shown == 0)
                    && let Some(change) = changes.get(changes_shown)
                    && let Some((thread, message_id)) = owner.zip(reply)
                {
                    let id = format!("{message_id}#{changes_shown}");
                    stack = stack.child(change_card(s, thread, &id, change, streaming, k));
                    changes_shown += 1;
                }
            }
            MarkdownSegment::CodeBlock {
                language,
                title,
                code,
                closed,
                ..
            } => {
                let block_key = format!("{msg_id}:f{fence_idx}");
                fence_idx += 1;
                let find_keyed = take_key(&|f| f.is_in_text(&code));
                stack = stack.child(render_markdown_code_block(
                    s,
                    CodeBlockProps {
                        owner,
                        block_key: &block_key,
                        language: &language,
                        title: title.as_deref(),
                        code: &code,
                        closed,
                        streaming,
                        find,
                        find_keyed,
                    },
                    k,
                ));
            }
        }
    }
    stack
}

pub(super) fn render_message_attachment_chip(s: &AppState, att: &ChatAttachmentSummary, k: &Kit) -> El {
    let c = &k.c;
    if att.is_image()
        && let Some(img) = s.attachment_previews.get(&att.id)
    {
        return super::items::lightbox_image_tile(
            format!("msg-att/{}", att.id),
            att.id.clone(),
            att.name.clone(),
            img,
            144.0,
            96.0,
            k,
        );
    }
    row()
        .key(format!("msg-att/{}", att.id))
        .px(8.0)
        .py(4.0)
        .gap(5.0)
        .radius(8.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .center_y()
        .child(
            icon(
                if att.is_image() {
                    &ICON_IMAGE
                } else {
                    &ICON_FILE
                },
                12.5,
            )
            .color(if att.is_image() {
                c.bg_accent
            } else {
                c.text_muted
            }),
        )
        .child(
            text(att.name.clone())
                .max_w(180.0)
                .font(meta_medium_font(k))
                .color(c.text_base)
                .truncate(),
        )
        .child(
            text(format_byte_size(att.size_bytes))
                .font(meta_font(k))
                .color(c.text_faint),
        )
}

/// The lines of a change that fit in the timeline, and how many there are besides.
pub(super) fn diff_preview(
    old_str: Option<&str>,
    new_str: Option<&str>,
    diff_str: Option<&str>,
) -> (Vec<(char, String)>, usize) {
    /// Lines of a patch, and of the text before and after a change.
    const SHOWN: usize = 24;
    const OLD_SHOWN: usize = 10;

    let mut lines: Vec<(char, String)> = Vec::new();
    let mut more = 0;
    if let Some(raw) = diff_str {
        // The file's name is above the lines already.
        let headers = if raw.lines().any(|line| line.starts_with("@@")) {
            raw.lines().take_while(|line| !line.starts_with("@@")).count()
        } else {
            0
        };
        let body = raw.lines().skip(headers);
        more = body.clone().count().saturating_sub(SHOWN);
        for line in body.take(SHOWN) {
            if let Some(rest) = line.strip_prefix('+') {
                lines.push(('+', rest.to_owned()));
            } else if let Some(rest) = line.strip_prefix('-') {
                lines.push(('-', rest.to_owned()));
            } else if line.starts_with('@') {
                lines.push(('@', line.to_owned()));
            } else {
                lines.push((' ', line.strip_prefix(' ').unwrap_or(line).to_owned()));
            }
        }
    } else {
        for (sign, side, shown) in
            [('-', old_str, OLD_SHOWN), ('+', new_str, SHOWN - OLD_SHOWN)]
        {
            let side = side.unwrap_or_default();
            more += side.lines().count().saturating_sub(shown);
            lines.extend(side.lines().take(shown).map(|line| (sign, line.to_owned())));
        }
    }
    (lines, more)
}

/// The lines of a change in a frame of their own.
pub(super) fn render_diff_lines(lines: Vec<(char, String)>, k: &Kit) -> El {
    col()
        .w_full()
        .py(6.0)
        .fill(k.c.bg_deep)
        .radius(k.radius.sm)
        .border(1.0, k.c.border_weak)
        .children(diff_line_rows(lines, k))
}

/// The lines of a change, for a frame that is there already.
pub(super) fn diff_line_rows(lines: Vec<(char, String)>, k: &Kit) -> Vec<El> {
    let c = &k.c;
    let add_bg = c.success.bg.alpha(0.28);
    let del_bg = c.danger.bg.alpha(0.28);
    let font = mono_small(k);

    lines
        .into_iter()
        .enumerate()
        .map(|(idx, (kind, content))| {
            let (bg, gutter, fg) = match kind {
                '+' => (add_bg, "+", c.success.fg),
                '-' => (del_bg, "-", c.danger.fg),
                '@' => (Color::TRANSPARENT, " ", c.info.fg),
                _ => (Color::TRANSPARENT, " ", c.text_muted),
            };
            row()
                .key(format!("dl-{idx}"))
                .w_full()
                .px(12.0)
                .py(0.5)
                .gap(6.0)
                .fill(bg)
                .child(text(gutter.to_owned()).w(10.0).font(font).color(fg))
                .child(
                    text(content)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(font)
                        .color(fg)
                        .wrap_anywhere(),
                )
        })
        .collect()
}

pub(super) fn has_markdown_formatting(text: &str) -> bool {
    text.contains("```")
        || text.contains('`')
        || text.contains("**")
        || text.contains("](")
        || text.contains("https://")
        || text.contains("http://")
        || text.lines().any(|line| {
            let t = line.trim_start();
            t.starts_with("- ")
                || t.starts_with("* ")
                || t.starts_with("# ")
                || t.starts_with("## ")
                || t.starts_with("> ")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(src: &str) -> Vec<String> {
        split_markdown_fences(src)
            .into_iter()
            .filter_map(|segment| match segment {
                MarkdownSegment::CodeBlock { code, .. } => Some(code),
                MarkdownSegment::Prose(_) => None,
            })
            .collect()
    }

    #[test]
    fn code_loses_the_indent_of_its_fence_and_no_more() {
        let src = "Steps:\n  ```sh\n  if true; then\n      ls\n fi\n\n  ```\nDone";
        assert_eq!(code(src), ["if true; then\n    ls\nfi\n\n"]);
        assert_eq!(code("```\n  two\n```"), ["  two\n"], "its own indent stays");
        assert_eq!(code("   ~~~\n   a\n"), ["a\n"], "while it is still being written");
    }

    #[test]
    fn a_line_break_matters_in_what_the_user_wrote() {
        let src = "**First** line\nsecond line";
        let found = |author: MessageAuthor, query| {
            FindTerm { query, current: true, item_id: "u-1", dialect: Dialect::new() }
                .by(author)
                .is_in_message(src)
        };
        let agent = MessageAuthor::Assistant { streaming: false };
        assert!(found(agent, "line second"), "the agent's lines run on");
        assert!(!found(MessageAuthor::User, "line second"));
        assert!(found(MessageAuthor::User, "second line") && found(agent, "second line"));
    }

    #[test]
    fn blank_and_multibyte_diff_lines_do_not_panic() {
        let (lines, more) = diff_preview(
            None,
            None,
            Some("@@ -1,4 +1,4 @@\n\n context café\n-old — line\n+new — line\n"),
        );
        assert_eq!(more, 0);
        assert_eq!(lines[0].0, '@');
        assert_eq!(lines[1], (' ', String::new()));
        assert_eq!(lines[2], (' ', "context café".to_owned()));
        assert_eq!(lines[3], ('-', "old — line".to_owned()));
        assert_eq!(lines[4], ('+', "new — line".to_owned()));
    }

    #[test]
    fn streaming_fence_prefix_is_deterministic_and_bucketed() {
        assert_eq!(streaming_highlight_prefix_len("let x = 1;"), 0);
        let two_lines = "let x = 1;\nlet y = ";
        assert_eq!(streaming_highlight_prefix_len(two_lines), "let x = 1;\n".len());
        // Adding tokens on the trailing incomplete line keeps the highlighted prefix identical.
        assert_eq!(
            streaming_highlight_prefix_len("let x = 1;\nlet y = 42 + 99"),
            "let x = 1;\n".len()
        );
        // Above 2 KB, growth within the same 512-byte bucket keeps the prefix unchanged.
        let mut big = "fn f() { let s = \"café\"; }\n".repeat(90);
        assert!(big.len() > 2048);
        let p1 = streaming_highlight_prefix_len(&big);
        assert!(p1 > 0 && big.is_char_boundary(p1));
        assert!(big[..p1].ends_with('\n'));
        big.push_str("let tail = 1;\n");
        if (big.len() & !511) == ((big.len() - "let tail = 1;\n".len()) & !511) {
            assert_eq!(streaming_highlight_prefix_len(&big), p1);
        }

        // Calling cached_highlight_spans with cacheable=false is deterministic across cache hits/misses.
        let kit = crate::ui::theme::t3_kit(true);
        let a = cached_highlight_spans(true, "rust", two_lines, fnv1a_str(two_lines), false, &kit);
        let b = cached_highlight_spans(true, "rust", two_lines, fnv1a_str(two_lines), false, &kit);
        assert_eq!(a.len(), b.len());
        assert!(!a.is_empty());
    }
}
