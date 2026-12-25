#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::hash::{Hash, Hasher};

use rune::{Block, Key, KeyEvent, Mark, MarkRange, Span, TextEdit};
use rune_kit::Kit;
use rune_kit::syntax::{Highlighter, SyntaxTheme};

use crate::ui::theme::{FastHasher, is_dark};

/// Markdown inline marks allowed inside T3 Code's chat composers.
/// Omitting `Mark::Underline` matches Markdown storage and keeps `⌘U` free for the Usage shortcut.
pub fn markdown_allowed_marks() -> [Mark; 5] {
    [
        Mark::Bold,
        Mark::Italic,
        Mark::Strike,
        Mark::Code,
        Mark::Link(String::new()),
    ]
}

/// Construct a rich Markdown-capable `TextEdit` for main or side chat composers.
/// Plain text stays lightweight, while Markdown headings, lists, quotes, code blocks,
/// horizontal rules, and inline formatting hydrate directly into native rich blocks & marks.
pub fn new_rich_edit(markdown: &str) -> TextEdit {
    if markdown.is_empty() {
        return TextEdit::new("")
            .rich()
            .allow_marks(markdown_allowed_marks());
    }
    let (plain, marks, blocks) = parse_markdown_to_parts(markdown);
    let has_rich = !marks.is_empty() || blocks.iter().any(|b| *b != Block::Paragraph);
    let mut ed = if has_rich {
        TextEdit::from_parts(plain, marks, blocks)
    } else {
        TextEdit::new(plain).rich()
    }
    .allow_marks(markdown_allowed_marks());
    let end = ed.text.len();
    ed.anchor = end;
    ed.focus = end;
    ed
}

/// Serialize a composer `TextEdit` back into clean GitHub-Flavored Markdown.
/// Plain unformatted input returns verbatim with zero transformation.
pub fn to_markdown(edit: &TextEdit) -> String {
    if edit.is_plain() {
        return edit.text.clone();
    }
    let paras = edit.paragraphs();
    if paras.is_empty() {
        return String::new();
    }
    let marks = edit.marks();
    let soft_breaks = edit.soft_breaks();
    let mut out_lines: Vec<String> = Vec::with_capacity(paras.len() + 4);
    let mut numbered_counters: [usize; 16] = [0; 16];
    let mut in_code = false;

    for (idx, para) in paras.iter().enumerate() {
        let is_soft_continuation = soft_breaks.binary_search(&(idx as u32)).is_ok();
        if para.block == Block::Code {
            if !in_code {
                out_lines.push("```".to_owned());
                in_code = true;
            }
            let raw = edit.text.get(para.range.clone()).unwrap_or("");
            out_lines.push(raw.to_owned());
            let next_is_code = paras.get(idx + 1).is_some_and(|p| p.block == Block::Code);
            if !next_is_code {
                out_lines.push("```".to_owned());
                in_code = false;
            }
            numbered_counters = [0; 16];
            continue;
        }

        if !matches!(para.block, Block::Numbered(_)) {
            numbered_counters = [0; 16];
        }

        if para.block == Block::Rule {
            out_lines.push("---".to_owned());
            continue;
        }

        let inline = serialize_inline_range(&edit.text, para.range.start, para.range.end, marks);
        let line = match para.block {
            Block::Paragraph => inline,
            Block::Heading(level) => {
                if is_soft_continuation {
                    inline
                } else {
                    let hashes = "#".repeat((level.clamp(1, 6)) as usize);
                    if inline.is_empty() {
                        hashes
                    } else {
                        format!("{hashes} {inline}")
                    }
                }
            }
            Block::Quote => {
                if inline.is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {inline}")
                }
            }
            Block::Bullet(level) => {
                let indent = "  ".repeat(level as usize);
                let is_list_continuation =
                    is_soft_continuation && idx > 0 && paras[idx - 1].block == para.block;
                if is_list_continuation {
                    format!("{indent}  {inline}")
                } else {
                    format!("{indent}- {inline}")
                }
            }
            Block::Numbered(level) => {
                let indent = "  ".repeat(level as usize);
                let is_list_continuation =
                    is_soft_continuation && idx > 0 && paras[idx - 1].block == para.block;
                if is_list_continuation {
                    format!("{indent}   {inline}")
                } else {
                    let lv = (level as usize).min(numbered_counters.len() - 1);
                    for c in numbered_counters.iter_mut().skip(lv + 1) {
                        *c = 0;
                    }
                    numbered_counters[lv] += 1;
                    format!("{indent}{}. {inline}", numbered_counters[lv])
                }
            }
            Block::Code | Block::Rule => inline,
        };
        out_lines.push(line);
    }

    out_lines.join("\n")
}

/// Returns the trigger character if `ev` is a plain typing keystroke that can complete a live
/// Markdown input rule (never Undo, Redo, Backspace, Delete, Paste, or navigation keys).
pub fn typing_trigger_for_key(ev: &KeyEvent) -> Option<char> {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return None;
    }
    if let Key::Text(ref s) = ev.key {
        let mut chars = s.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && matches!(ch, ' ' | '*' | '~' | '`' | ')')
        {
            return Some(ch);
        }
    }
    None
}

/// Apply live Markdown input rules around a collapsed caret ONLY for an explicit typing trigger.
/// Never runs on Undo (`⌘Z`), Backspace, Delete, or paste — so `⌘Z` cleanly restores raw syntax
/// without immediately re-converting it.
pub fn apply_live_markdown_rules_for_trigger(edit: &mut TextEdit, trigger: Option<char>) -> bool {
    let Some(trigger_ch) = trigger else {
        return false;
    };
    apply_live_markdown_rules_inner(edit, Some(trigger_ch))
}

/// Convenience helper for tests and direct callers applying live rules right after typing.
#[cfg(test)]
pub fn apply_live_markdown_rules(edit: &mut TextEdit) -> bool {
    let trigger = edit
        .text
        .get(..edit.focus.min(edit.text.len()))
        .and_then(|prefix| prefix.chars().next_back());
    apply_live_markdown_rules_inner(edit, trigger)
}

fn replace_line_with_block(edit: &mut TextEdit, range: std::ops::Range<usize>, block: Block) {
    edit.undo_group(|e| {
        e.set_selection(range.start, range.end);
        e.insert("");
        e.set_block(block);
    });
}

fn apply_live_markdown_rules_inner(edit: &mut TextEdit, trigger: Option<char>) -> bool {
    if !edit.is_rich() || edit.anchor != edit.focus {
        return false;
    }
    let pos = edit.focus;
    if pos > edit.text.len() || !edit.text.is_char_boundary(pos) {
        return false;
    }

    let line_idx = edit.line_of_byte(pos);
    let line_range = edit.line_range(line_idx);
    let current_block = edit.current_block();

    // Closing fence inside Block::Code: typing the 3rd backtick of "```" on its own line exits.
    if current_block == Block::Code {
        if trigger == Some('`') {
            let line_text = edit.text.get(line_range.clone()).unwrap_or("");
            if pos == line_range.end && line_text == "```" {
                replace_line_with_block(edit, line_range, Block::Paragraph);
                return true;
            }
        }
        return false;
    }

    // 1. Block-level start-of-line triggers on Space (on plain Paragraph lines, or on soft-broken
    //    continuation lines where typing `- ` / `1. ` / `# ` / `> ` starts a real block and clears
    //    the soft_break so the bullet/number marker renders and serializes properly).
    let is_soft_line = edit.soft_breaks().binary_search(&(line_idx as u32)).is_ok();
    if trigger == Some(' ') && pos > line_range.start {
        let before_caret = &edit.text[line_range.start..pos];
        if (current_block == Block::Paragraph || is_soft_line)
            && let Some((prefix_len, target_block)) = match_block_trigger(before_caret)
        {
            let prefix_end = line_range.start + prefix_len;
            let start = line_range.start;
            edit.undo_group(|e| {
                if is_soft_line && start > 0 && e.text.as_bytes().get(start - 1) == Some(&b'\n') {
                    // Replace the soft-broken `\n` + trigger prefix with a fresh hard `\n` so
                    // Rune removes `line_idx` from `soft_breaks` and renders the bullet marker.
                    e.set_selection(start - 1, prefix_end);
                    e.insert("\n");
                } else {
                    e.set_selection(start, prefix_end);
                    e.insert("");
                }
                match target_block {
                    BlockTrigger::Block(b) => e.set_block(b),
                    BlockTrigger::Rule => e.insert_rule(),
                }
            });
            return true;
        }
        // If already on an empty bullet item (e.g. after pressing Enter / Shift+Enter in a bullet
        // list) and the user types `- ` / `* ` / `+ ` out of habit, absorb the redundant marker.
        if matches!(current_block, Block::Bullet(_))
            && matches!(before_caret, "- " | "* " | "+ ")
        {
            let start = line_range.start;
            edit.undo_group(|e| {
                e.set_selection(start, pos);
                e.insert("");
            });
            return true;
        }
    }

    // 2. Inline Markdown triggers right before the caret (skip when caret is inside inline Code).
    if edit.has_mark(&Mark::Code) {
        return false;
    }
    let before_caret = &edit.text[line_range.start..pos];

    // Inline link: `[label](https://...)` or `[label](http://...)`
    if trigger == Some(')')
        && before_caret.ends_with(')')
        && let Some((rel_start, label, url)) = match_trailing_link(before_caret)
    {
        let abs_start = line_range.start + rel_start;
        let label_len = label.len();
        edit.undo_group(|e| {
            e.set_selection(abs_start, pos);
            e.insert(&label);
            e.set_selection(abs_start, abs_start + label_len);
            e.set_link(Some(&url));
            e.set_caret(abs_start + label_len);
            e.set_link(None);
        });
        return true;
    }

    // Paired delimiters: `**bold**`, `~~strike~~`, `` `code` ``, `*italic*`.
    let inline_match = match trigger {
        Some('*') => match_trailing_delim(before_caret, "**", Mark::Bold)
            .or_else(|| match_trailing_single_star(before_caret)),
        Some('~') => match_trailing_delim(before_caret, "~~", Mark::Strike),
        Some('`') => match_trailing_delim(before_caret, "`", Mark::Code),
        _ => None,
    };

    if let Some((rel_start, inner, mark)) = inline_match {
        let abs_start = line_range.start + rel_start;
        let inner_len = inner.len();
        edit.undo_group(|e| {
            e.set_selection(abs_start, pos);
            e.insert(&inner);
            e.set_selection(abs_start, abs_start + inner_len);
            e.set_mark(mark.clone());
            e.set_caret(abs_start + inner_len);
            // Disarm the mark at the trailing edge so subsequent typing returns to plain prose.
            if e.has_mark(&mark) {
                e.toggle_mark(mark);
            }
        });
        return true;
    }

    false
}

/// Handle Markdown formatting shortcuts, selection wrapping, inline-code edge escape, and
/// fenced code-block Enter transitions BEFORE Rune's native `TextEdit::key` runs.
///
/// Leaves native list continuation, empty-list lifting, Shift+Enter soft breaks, Tab/Shift+Tab
/// list indent/outdent, Backspace block lifting, and Down/Right block escape to Rune's built-in
/// rich `TextEdit::key` so we never fight the editor's own undo groups or IME handling.
pub fn handle_markdown_key(edit: &mut TextEdit, ev: &KeyEvent) -> bool {
    if !edit.is_rich() {
        return false;
    }

    // `⌘B` bolds an active text selection (empty selection keeps `⌘B` toggling the sidebar).
    if ev.is_command('b') && !ev.mods.shift && !ev.mods.alt && edit.anchor != edit.focus {
        edit.toggle_mark(Mark::Bold);
        return true;
    }
    // `⌘E` toggles inline code.
    if ev.is_command('e') && !ev.mods.shift && !ev.mods.alt {
        edit.toggle_mark(Mark::Code);
        return true;
    }
    // `⌘⇧X` toggles strikethrough.
    if ev.is_command('x') && ev.mods.shift && !ev.mods.alt {
        edit.toggle_mark(Mark::Strike);
        return true;
    }
    // `⌘⇧7` numbered list, `⌘⇧8` bullet list, `⌘⇧9` blockquote, `⌘⌥C` code block.
    if ev.is_command('7') && ev.mods.shift && !ev.mods.alt {
        edit.toggle_block(Block::Numbered(0));
        return true;
    }
    if ev.is_command('8') && ev.mods.shift && !ev.mods.alt {
        edit.toggle_block(Block::Bullet(0));
        return true;
    }
    if ev.is_command('9') && ev.mods.shift && !ev.mods.alt {
        edit.toggle_block(Block::Quote);
        return true;
    }
    if ev.is_command('c') && ev.mods.alt && !ev.mods.shift {
        edit.toggle_block(Block::Code);
        return true;
    }

    // Surround non-empty selection on typing `` ` ``, `*`, `~` (matching Electron Tiptap).
    if !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && edit.anchor != edit.focus
        && edit.current_block() != Block::Code
        && let Key::Text(ref typed) = ev.key
    {
        let mark = match typed.as_str() {
            "`" => Some(Mark::Code),
            "*" => Some(if edit.has_mark(&Mark::Italic) {
                Mark::Bold
            } else {
                Mark::Italic
            }),
            "~" => Some(Mark::Strike),
            _ => None,
        };
        if let Some(m) = mark {
            let (_, end) = edit.range();
            edit.undo_group(|e| {
                if m == Mark::Bold && e.has_mark(&Mark::Italic) {
                    e.remove_mark(&Mark::Italic);
                }
                e.set_mark(m.clone());
                e.set_caret(end);
                if e.has_mark(&m) {
                    e.toggle_mark(m);
                }
            });
            return true;
        }
    }

    // Pressing Space right at the trailing edge of inline `Code` exits `Mark::Code` cleanly so
    // the user is never trapped typing monospace after navigating back to an inline code span.
    if !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && edit.anchor == edit.focus
        && edit.current_block() != Block::Code
        && edit.has_mark(&Mark::Code)
        && matches!(&ev.key, Key::Text(s) if s == " ")
    {
        let pos = edit.focus;
        let at_code_end = edit
            .marks()
            .iter()
            .any(|m| m.mark == Mark::Code && m.end == pos && m.start < pos)
            && !edit
                .marks()
                .iter()
                .any(|m| m.mark == Mark::Code && m.start <= pos && pos < m.end);
        if at_code_end {
            edit.toggle_mark(Mark::Code);
            // Fall through to let Rune insert the Space normally without Mark::Code.
            return false;
        }
    }

    // In chat composers (where plain Enter submits), Shift+Enter is how users insert a normal new
    // line. Rune's default Shift+Enter on rich TextEdit creates a `soft_break` (`<br>`), which
    // suppresses bullet/number markers and turns `- ` into two leading spaces. Insert a real hard
    // newline instead so `- `, `1. `, `# `, `> ` work naturally after Shift+Enter, and Shift+Enter
    // inside a bullet/numbered list starts the next real list item (or exits when empty).
    if ev.key == Key::Enter && ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
        let (a, b) = edit.range();
        let blk = edit.current_block();
        if a == b {
            let line_idx = edit.line_of_byte(a);
            let line_range = edit.line_range(line_idx);
            if line_range.is_empty() && matches!(blk, Block::Bullet(_) | Block::Numbered(_)) {
                edit.set_block(Block::Paragraph);
                return true;
            }
        }
        let next_blk = match blk {
            Block::Heading(_) | Block::Rule => Block::Paragraph,
            other => other,
        };
        edit.undo_group(|e| {
            e.insert("\n");
            if e.current_block() != next_blk {
                e.set_block(next_blk);
            }
        });
        return true;
    }

    // Fenced code block Enter transitions (``` or ```lang + Enter to open, ``` + Enter to close).
    // All other Enter handling (list continuation, empty list exit, Shift+Enter soft break,
    // trailing blank line exit in Block::Code) is handled natively by Rune's `TextEdit::key`.
    if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
        let (a, b) = edit.range();
        if a != b {
            return false;
        }
        let line_idx = edit.line_of_byte(a);
        let line_range = edit.line_range(line_idx);
        let line_text = edit.text.get(line_range.clone()).unwrap_or("");
        let blk = edit.current_block();

        if blk == Block::Paragraph && is_opening_code_fence(line_text) && a == line_range.end {
            replace_line_with_block(edit, line_range, Block::Code);
            return true;
        }
        if blk == Block::Code && line_text == "```" && a == line_range.end {
            replace_line_with_block(edit, line_range, Block::Paragraph);
            return true;
        }
    }

    false
}

/// Convert pasted plain-text Markdown into native Rune rich blocks & marks via `paste_html`
/// (single atomic undo step, exact caret/selection splice, safe HTML escaping).
/// Returns `true` when the paste was consumed as rich Markdown, `false` to let Rune handle
/// plain text or clipboard HTML natively.
pub fn try_paste_markdown(edit: &mut TextEdit, plain: &str, clipboard_html: Option<&str>) -> bool {
    if !edit.is_rich() || plain.is_empty() || edit.current_block() == Block::Code {
        return false;
    }
    // If clipboard already carries semantic rich HTML (from browser/Docs/Slack/Linear), let Rune's
    // native `paste_html` handle it directly.
    if let Some(html) = clipboard_html
        && has_semantic_rich_html(html)
    {
        return false;
    }
    if !looks_like_markdown(plain) {
        return false;
    }
    let html = markdown_to_safe_html(plain);
    edit.paste_html(&html, plain);
    true
}

fn has_semantic_rich_html(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    [
        "<b", "<strong", "<i", "<em", "<code", "<pre", "<ul", "<ol", "<li", "<blockquote", "<h1",
        "<h2", "<h3", "<h4", "<h5", "<h6", "<del", "<s ", "<s\t", "<s>", "<a ",
    ]
    .iter()
    .any(|tag| lower.contains(tag))
}

fn looks_like_markdown(input: &str) -> bool {
    let (plain, marks, blocks) = parse_markdown_to_parts(input);
    !marks.is_empty() || blocks.iter().any(|b| *b != Block::Paragraph) || plain != input
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn markdown_to_safe_html(markdown: &str) -> String {
    let (plain, marks, blocks) = parse_markdown_to_parts(markdown);
    let temp = TextEdit::from_parts(plain, marks, blocks).allow_marks(markdown_allowed_marks());
    let paras = temp.paragraphs();
    let all_marks = temp.marks();
    let mut out = String::with_capacity(markdown.len() * 2 + 32);
    let mut i = 0;

    while i < paras.len() {
        match paras[i].block {
            Block::Code => {
                out.push_str("<pre><code>");
                let mut first = true;
                while i < paras.len() && paras[i].block == Block::Code {
                    if !first {
                        out.push('\n');
                    }
                    first = false;
                    let raw = temp.text.get(paras[i].range.clone()).unwrap_or("");
                    out.push_str(&escape_html(raw));
                    i += 1;
                }
                out.push_str("</code></pre>");
            }
            Block::Bullet(_) | Block::Numbered(_) => {
                let is_bullet = matches!(paras[i].block, Block::Bullet(_));
                let start = i;
                while i < paras.len()
                    && if is_bullet {
                        matches!(paras[i].block, Block::Bullet(_))
                    } else {
                        matches!(paras[i].block, Block::Numbered(_))
                    }
                {
                    i += 1;
                }
                render_list_html(
                    &mut out,
                    if is_bullet { "ul" } else { "ol" },
                    paras[start..i].iter().map(|p| {
                        render_inline_html(&temp.text, p.range.start, p.range.end, all_marks)
                    }),
                );
            }
            Block::Quote => {
                out.push_str("<blockquote>");
                let mut first = true;
                while i < paras.len() && paras[i].block == Block::Quote {
                    if !first {
                        out.push_str("<br>");
                    }
                    first = false;
                    out.push_str(&render_inline_html(
                        &temp.text,
                        paras[i].range.start,
                        paras[i].range.end,
                        all_marks,
                    ));
                    i += 1;
                }
                out.push_str("</blockquote>");
            }
            Block::Heading(lvl) => {
                let n = lvl.clamp(1, 6);
                out.push_str(&format!("<h{n}>"));
                out.push_str(&render_inline_html(
                    &temp.text,
                    paras[i].range.start,
                    paras[i].range.end,
                    all_marks,
                ));
                out.push_str(&format!("</h{n}>"));
                i += 1;
            }
            Block::Rule => {
                out.push_str("<hr>");
                i += 1;
            }
            Block::Paragraph => {
                out.push_str("<p>");
                out.push_str(&render_inline_html(
                    &temp.text,
                    paras[i].range.start,
                    paras[i].range.end,
                    all_marks,
                ));
                out.push_str("</p>");
                i += 1;
            }
        }
    }
    out
}

fn render_list_html(out: &mut String, tag: &str, lines: impl IntoIterator<Item = String>) {
    out.push('<');
    out.push_str(tag);
    out.push('>');
    for line in lines {
        out.push_str("<li>");
        out.push_str(&line);
        out.push_str("</li>");
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

#[derive(Default)]
struct ActiveMarks<'a> {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<&'a str>,
}

fn for_each_marked_run<'a>(
    text: &'a str,
    start: usize,
    end: usize,
    marks: &'a [MarkRange],
    mut f: impl FnMut(&'a str, ActiveMarks<'a>),
) {
    if start >= end {
        return;
    }
    let mut local: Vec<(usize, usize, &'a Mark)> = Vec::new();
    let mut cuts: Vec<usize> = vec![start, end];
    for m in marks {
        let a = m.start.max(start);
        let b = m.end.min(end);
        if a < b {
            local.push((a, b, &m.mark));
            cuts.push(a);
            cuts.push(b);
        }
    }
    if local.is_empty() {
        if let Some(chunk) = text.get(start..end)
            && !chunk.is_empty()
        {
            f(chunk, ActiveMarks::default());
        }
        return;
    }
    cuts.sort_unstable();
    cuts.dedup();
    for seg in cuts.windows(2) {
        let (a, b) = (seg[0], seg[1]);
        let chunk = text.get(a..b).unwrap_or("");
        if chunk.is_empty() {
            continue;
        }
        let mut active = ActiveMarks::default();
        for &(ma, mb, mark) in &local {
            if ma <= a && mb >= b {
                match mark {
                    Mark::Bold => active.bold = true,
                    Mark::Italic => active.italic = true,
                    Mark::Strike => active.strike = true,
                    Mark::Code => active.code = true,
                    Mark::Link(u) => active.link = Some(u.as_str()),
                    _ => {}
                }
            }
        }
        f(chunk, active);
    }
}

fn render_inline_html(text: &str, start: usize, end: usize, marks: &[MarkRange]) -> String {
    if start >= end {
        return String::new();
    }
    let mut out = String::with_capacity((end - start) * 2 + 16);
    for_each_marked_run(text, start, end, marks, |chunk, m| {
        let mut piece = escape_html(chunk);
        if m.code {
            piece = format!("<code>{piece}</code>");
        } else {
            if m.strike {
                piece = format!("<del>{piece}</del>");
            }
            if m.italic {
                piece = format!("<i>{piece}</i>");
            }
            if m.bold {
                piece = format!("<b>{piece}</b>");
            }
        }
        if let Some(url) = m.link {
            piece = format!("<a href=\"{}\">{piece}</a>", escape_html(url));
        }
        out.push_str(&piece);
    });
    out
}

/// Syntax-highlight contiguous `Block::Code` runs inside a composer `TextArea`.
/// Cached in a small thread-local LRU keyed on text + code-paragraph spans + theme palette so
/// non-typing redraws (cursor blink, hover, streaming in the timeline) skip re-highlighting.
pub fn code_block_highlight_spans(edit: &TextEdit, k: &Kit) -> Vec<Span> {
    if edit.is_plain() || !edit.blocks().contains(&Block::Code) {
        return Vec::new();
    }
    type SyntaxThemeSlot = Option<(u64, SyntaxTheme)>;
    type CodeHighlightCache = Vec<(u64, Vec<Span>)>;
    thread_local! {
        static THEMES: RefCell<(SyntaxThemeSlot, SyntaxThemeSlot)> =
            const { RefCell::new((None, None)) };
        static CACHE: RefCell<CodeHighlightCache> = const { RefCell::new(Vec::new()) };
    }
    let dark = is_dark(k);
    let color_key = |c: rune::Color| [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()];
    let mut th = FastHasher::new();
    (
        dark,
        color_key(k.c.bg_base),
        color_key(k.c.text_base),
        color_key(k.c.text_accent),
        color_key(k.c.success.fg),
        color_key(k.c.warning.fg),
    )
        .hash(&mut th);
    let theme_key = th.finish();
    let paras = edit.paragraphs();
    let mut h = FastHasher::new();
    theme_key.hash(&mut h);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < paras.len() {
        if paras[i].block == Block::Code {
            let start = paras[i].range.start;
            let mut end = paras[i].range.end;
            while i + 1 < paras.len() && paras[i + 1].block == Block::Code {
                i += 1;
                end = paras[i].range.end;
            }
            if let Some(code) = edit.text.get(start..end) {
                (start, end).hash(&mut h);
                code.hash(&mut h);
                ranges.push((start, end));
            }
        }
        i += 1;
    }
    let key = h.finish();
    if let Some(hit) = CACHE.with(|c| {
        let mut entries = c.borrow_mut();
        if let Some(pos) = entries.iter().position(|(cached_key, _)| *cached_key == key) {
            let entry = entries.remove(pos);
            let spans = entry.1.clone();
            entries.push(entry);
            Some(spans)
        } else {
            None
        }
    }) {
        return hit;
    }
    let out = THEMES.with(|themes| {
        let mut slot = themes.borrow_mut();
        let entry = if dark { &mut slot.0 } else { &mut slot.1 };
        if entry.as_ref().is_none_or(|(tk, _)| *tk != theme_key) {
            *entry = Some((theme_key, SyntaxTheme::from_kit(k)));
        }
        let theme = &entry.as_ref().unwrap().1;
        let mut out = Vec::new();
        for (start, end) in ranges {
            if let Some(code) = edit.text.get(start..end) {
                let lang = infer_code_language(code);
                let hl = Highlighter::builtin().highlight(lang, code);
                out.extend(theme.spans(&hl, start));
            }
        }
        out
    });
    CACHE.with(|c| {
        let mut entries = c.borrow_mut();
        if entries.len() >= 4 {
            entries.remove(0);
        }
        entries.push((key, out.clone()));
    });
    out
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
enum BlockTrigger {
    Block(Block),
    Rule,
}

fn match_block_trigger(before_caret: &str) -> Option<(usize, BlockTrigger)> {
    match before_caret {
        "- " | "* " | "+ " => Some((2, BlockTrigger::Block(Block::Bullet(0)))),
        "> " => Some((2, BlockTrigger::Block(Block::Quote))),
        "# " => Some((2, BlockTrigger::Block(Block::Heading(1)))),
        "## " => Some((3, BlockTrigger::Block(Block::Heading(2)))),
        "### " => Some((4, BlockTrigger::Block(Block::Heading(3)))),
        "#### " => Some((5, BlockTrigger::Block(Block::Heading(4)))),
        "##### " => Some((6, BlockTrigger::Block(Block::Heading(5)))),
        "###### " => Some((7, BlockTrigger::Block(Block::Heading(6)))),
        "--- " => Some((4, BlockTrigger::Rule)),
        "``` " => Some((4, BlockTrigger::Block(Block::Code))),
        _ => {
            // Ordered list: any `1. `, `2. `, `10. ` at start of paragraph.
            let rest = before_caret.strip_suffix(". ")?;
            if !rest.is_empty() && rest.len() <= 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
                Some((before_caret.len(), BlockTrigger::Block(Block::Numbered(0))))
            } else {
                None
            }
        }
    }
}

fn is_opening_code_fence(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("```") else {
        return false;
    };
    let rest = rest.trim();
    rest.len() <= 24
        && rest
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '+' | '#' | '.'))
}

fn is_valid_opening_boundary(line: &str, open_pos: usize) -> bool {
    if open_pos == 0 {
        return true;
    }
    let Some(prev_ch) = line[..open_pos].chars().next_back() else {
        return true;
    };
    !prev_ch.is_alphanumeric() && prev_ch != '\\'
}

fn match_trailing_delim(line: &str, delim: &str, mark: Mark) -> Option<(usize, String, Mark)> {
    let body_end = line.len().checked_sub(delim.len())?;
    if !line.ends_with(delim) || body_end == 0 {
        return None;
    }
    let before_close = &line[..body_end];
    // Don't trigger on triple backticks (```) or triple asterisks (***).
    if delim == "`" && before_close.ends_with('`') {
        return None;
    }
    if delim == "**" && before_close.ends_with('*') {
        return None;
    }
    let open_pos = before_close.rfind(delim)?;
    if delim == "`" && open_pos > 0 && before_close.as_bytes()[open_pos - 1] == b'`' {
        return None;
    }
    if delim == "**" && open_pos > 0 && before_close.as_bytes()[open_pos - 1] == b'*' {
        return None;
    }
    if delim != "`" && !is_valid_opening_boundary(line, open_pos) {
        return None;
    }
    let inner = &before_close[open_pos + delim.len()..];
    if inner.is_empty() || inner.trim().is_empty() {
        return None;
    }
    if delim != "`"
        && (inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace))
    {
        return None;
    }
    Some((open_pos, inner.to_owned(), mark))
}

fn match_trailing_single_star(line: &str) -> Option<(usize, String, Mark)> {
    if !line.ends_with('*') || line.ends_with("**") || line.len() < 3 {
        return None;
    }
    let before_close = &line[..line.len() - 1];
    let bytes = before_close.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == b'*' {
            let prev_star = i > 0 && bytes[i - 1] == b'*';
            let next_star = i + 1 < bytes.len() && bytes[i + 1] == b'*';
            if prev_star || next_star {
                continue;
            }
            if !is_valid_opening_boundary(line, i) {
                return None;
            }
            let inner = &before_close[i + 1..];
            if !inner.is_empty()
                && !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
            {
                return Some((i, inner.to_owned(), Mark::Italic));
            }
            break;
        }
    }
    None
}

fn match_trailing_link(line: &str) -> Option<(usize, String, String)> {
    let inner_end = line.len().checked_sub(1)?;
    if !line.ends_with(')') {
        return None;
    }
    let sep = line[..inner_end].rfind("](")?;
    let url = &line[sep + 2..inner_end];
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.contains(char::is_whitespace)
    {
        return None;
    }
    let open = line[..sep].rfind('[')?;
    let label = &line[open + 1..sep];
    if label.is_empty() || label.contains('[') || label.contains(']') {
        return None;
    }
    Some((open, label.to_owned(), url.to_owned()))
}

fn parse_markdown_to_parts(input: &str) -> (String, Vec<MarkRange>, Vec<Block>) {
    let mut out_text = String::with_capacity(input.len());
    let mut marks: Vec<MarkRange> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut in_fence = false;

    let raw_lines: Vec<&str> = input.split('\n').collect();
    let mut idx = 0;
    while idx < raw_lines.len() {
        let raw = raw_lines[idx].strip_suffix('\r').unwrap_or(raw_lines[idx]);
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            if !in_fence && idx + 1 < raw_lines.len() {
                in_fence = true;
                idx += 1;
                continue;
            } else if in_fence {
                in_fence = false;
                idx += 1;
                continue;
            }
        }
        if !blocks.is_empty() {
            out_text.push('\n');
        }
        if in_fence {
            out_text.push_str(raw);
            blocks.push(Block::Code);
            idx += 1;
            continue;
        }

        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            blocks.push(Block::Rule);
            idx += 1;
            continue;
        }

        let (block, content) = parse_line_block(raw);
        parse_inline_markdown(content, &mut out_text, &mut marks);
        blocks.push(block);
        idx += 1;
    }

    if blocks.is_empty() {
        blocks.push(Block::Paragraph);
    }
    (out_text, marks, blocks)
}

fn parse_line_block(line: &str) -> (Block, &str) {
    // Headings `# ` .. `###### `
    let hash_count = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hash_count) && line.as_bytes().get(hash_count) == Some(&b' ') {
        return (Block::Heading(hash_count as u8), &line[hash_count + 1..]);
    }
    // Blockquote `> `
    if let Some(rest) = line.strip_prefix("> ") {
        return (Block::Quote, rest);
    }
    // Indentation level for bullet/numbered lists (2 spaces per level)
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    let indent_level = (leading_spaces / 2).min(6) as u8;
    let rest = &line[leading_spaces..];
    if let Some(body) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return (Block::Bullet(indent_level), body);
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && digits <= 4
        && rest.as_bytes().get(digits) == Some(&b'.')
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return (Block::Numbered(indent_level), &rest[digits + 2..]);
    }
    (Block::Paragraph, line)
}

fn try_parse_paired_delim(
    src: &str,
    i: usize,
    delim: &str,
    mark: Mark,
    out: &mut String,
    marks: &mut Vec<MarkRange>,
) -> Option<usize> {
    let dlen = delim.len();
    if !src[i..].starts_with(delim) || !is_valid_opening_boundary(src, i) {
        return None;
    }
    let rel_end = src[i + dlen..].find(delim)?;
    if rel_end == 0 {
        return None;
    }
    let inner = &src[i + dlen..i + dlen + rel_end];
    if inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace) {
        return None;
    }
    let start = out.len();
    out.push_str(inner);
    marks.push(MarkRange::new(start..out.len(), mark));
    Some(i + dlen + rel_end + dlen)
}

fn parse_inline_markdown(src: &str, out: &mut String, marks: &mut Vec<MarkRange>) {
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Inline code: `` `code` ``
        if bytes[i] == b'`'
            && let Some(rel_end) = src[i + 1..].find('`')
            && rel_end > 0
        {
            let start = out.len();
            let inner = &src[i + 1..i + 1 + rel_end];
            out.push_str(inner);
            let end = out.len();
            marks.push(MarkRange::new(start..end, Mark::Code));
            i += rel_end + 2;
            continue;
        }
        // Bold (`**text**`) and strikethrough (`~~text~~`)
        if let Some(next_i) = try_parse_paired_delim(src, i, "**", Mark::Bold, out, marks)
            .or_else(|| try_parse_paired_delim(src, i, "~~", Mark::Strike, out, marks))
        {
            i = next_i;
            continue;
        }
        // Italic: `*text*` (single star, with word boundary check so `2*3*4` stays literal)
        if bytes[i] == b'*'
            && !src[i..].starts_with("**")
            && is_valid_opening_boundary(src, i)
            && let Some(rel_end) = src[i + 1..].find('*')
            && rel_end > 0
        {
            let inner = &src[i + 1..i + 1 + rel_end];
            if !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
                && !inner.contains('*')
            {
                let start = out.len();
                out.push_str(inner);
                let end = out.len();
                marks.push(MarkRange::new(start..end, Mark::Italic));
                i += rel_end + 2;
                continue;
            }
        }
        // Link: `[label](https://...)`
        if bytes[i] == b'['
            && let Some(close_bracket) = src[i + 1..].find("](")
            && close_bracket > 0
        {
            let url_start = i + 1 + close_bracket + 2;
            if let Some(close_paren) = src[url_start..].find(')') {
                let label = &src[i + 1..i + 1 + close_bracket];
                let url = &src[url_start..url_start + close_paren];
                if (url.starts_with("https://") || url.starts_with("http://"))
                    && !url.contains(char::is_whitespace)
                    && !label.contains('[')
                {
                    let start = out.len();
                    out.push_str(label);
                    let end = out.len();
                    marks.push(MarkRange::new(start..end, Mark::Link(url.to_owned())));
                    i = url_start + close_paren + 1;
                    continue;
                }
            }
        }
        // Default: copy next UTF-8 char verbatim.
        if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
}

fn serialize_inline_range(text: &str, start: usize, end: usize, marks: &[MarkRange]) -> String {
    if start >= end {
        return String::new();
    }
    let mut out = String::with_capacity(end - start + 16);
    for_each_marked_run(text, start, end, marks, |chunk, m| {
        let mut piece = if m.code {
            if chunk.contains('`') {
                format!("`` {chunk} ``")
            } else {
                format!("`{chunk}`")
            }
        } else {
            let mut s = chunk.to_owned();
            if m.strike {
                s = format!("~~{s}~~");
            }
            if m.italic {
                s = format!("*{s}*");
            }
            if m.bold {
                s = format!("**{s}**");
            }
            s
        };
        if let Some(url) = m.link {
            piece = format!("[{piece}]({url})");
        }
        out.push_str(&piece);
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn live_markdown_input_rules_convert_blocks_and_inline_marks_and_serialize_round_trip() {
        let mut ed = new_rich_edit("");
        ed.insert("# ");
        assert!(apply_live_markdown_rules(&mut ed));
        assert_eq!(ed.current_block(), Block::Heading(1));
        ed.insert("Title");
        assert_eq!(to_markdown(&ed), "# Title");

        let mut list = new_rich_edit("");
        list.insert("- ");
        assert!(apply_live_markdown_rules(&mut list));
        assert_eq!(list.current_block(), Block::Bullet(0));
        list.insert("Check `foo` and **bar** and *baz* and ~~old~~");
        assert!(list.text.contains("foo"));

        // Trigger inline rules as user finishes each delimiter.
        let mut inline = new_rich_edit("");
        inline.insert("Check `foo`");
        assert!(apply_live_markdown_rules(&mut inline));
        assert_eq!(inline.text, "Check foo");
        assert!(inline.marks().iter().any(|m| m.mark == Mark::Code));
        assert!(!inline.has_mark(&Mark::Code), "mark disarms after conversion");

        inline.insert(" and **bar**");
        assert!(apply_live_markdown_rules(&mut inline));
        assert_eq!(inline.text, "Check foo and bar");
        assert!(inline.marks().iter().any(|m| m.mark == Mark::Bold));

        inline.insert(" [docs](https://t3.codes)");
        assert!(apply_live_markdown_rules(&mut inline));
        assert_eq!(
            to_markdown(&inline),
            "Check `foo` and **bar** [docs](https://t3.codes)"
        );

        // Full round-trip via `new_rich_edit` -> `to_markdown`.
        let doc = "# Plan\n- First `item`\n- **Bold** item\n> Quote line\n```rust\nlet x = 1;\n```";
        let hydrated = new_rich_edit(doc);
        assert!(hydrated.blocks().contains(&Block::Heading(1)));
        assert!(hydrated.blocks().contains(&Block::Bullet(0)));
        assert!(hydrated.blocks().contains(&Block::Quote));
        assert!(hydrated.blocks().contains(&Block::Code));
        let serialized = to_markdown(&hydrated);
        assert!(serialized.contains("# Plan"));
        assert!(serialized.contains("- First `item`"));
        assert!(serialized.contains("- **Bold** item"));
        assert!(serialized.contains("> Quote line"));
        assert!(serialized.contains("```\nlet x = 1;\n```"));
    }

    #[test]
    fn code_fence_enter_and_formatting_shortcuts_work_cleanly() {
        let mut ed = new_rich_edit("");
        ed.insert("```rust");
        let enter = KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        };
        assert!(handle_markdown_key(&mut ed, &enter));
        assert_eq!(ed.current_block(), Block::Code);
        assert!(ed.text.is_empty());

        ed.insert("let a = 1;");
        // Rune's native Enter inside Block::Code inserts a newline & exits on trailing blank line.
        let out = ed.key(&enter, None);
        assert!(!out.submit);
        assert_eq!(ed.text, "let a = 1;\n");
        let out2 = ed.key(&enter, None);
        assert!(!out2.submit);
        assert_eq!(ed.current_block(), Block::Paragraph);

        // ⌘B on non-empty selection toggles bold; empty selection leaves ⌘B for sidebar toggle.
        let mut sel = new_rich_edit("hello world");
        let cmd_b = KeyEvent {
            key: Key::Command('b'),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        };
        assert!(!handle_markdown_key(&mut sel, &cmd_b));
        sel.set_selection(0, 5);
        assert!(handle_markdown_key(&mut sel, &cmd_b));
        assert_eq!(to_markdown(&sel), "**hello** world");
    }

    #[test]
    fn undo_never_retriggers_word_boundaries_preserve_math_and_markdown_paste_hydrates() {
        // 1. Typing `**bold**` converts, then `⌘Z` restores raw `**bold**` and stays raw when no
        //    typing trigger fired!
        let mut ed = new_rich_edit("");
        ed.insert("**bold**");
        assert!(apply_live_markdown_rules_for_trigger(&mut ed, Some('*')));
        assert_eq!(ed.text, "bold");
        ed.undo();
        assert_eq!(ed.text, "**bold**");
        assert!(!apply_live_markdown_rules_for_trigger(&mut ed, None));
        assert_eq!(ed.text, "**bold**", "undo must never immediately re-convert");

        // 2. Math/globs like `2*3*` do NOT corrupt into italic.
        let mut math = new_rich_edit("");
        math.insert("2*3*");
        assert!(!apply_live_markdown_rules_for_trigger(&mut math, Some('*')));
        assert_eq!(math.text, "2*3*");

        // 3. Typing `` ` `` over a selection wraps it in inline code instead of deleting it.
        let mut wrap = new_rich_edit("hello world");
        wrap.set_selection(6, 11);
        let tick = KeyEvent {
            key: Key::Text("`".to_owned()),
            mods: Mods::default(),
        };
        assert!(handle_markdown_key(&mut wrap, &tick));
        assert_eq!(to_markdown(&wrap), "hello `world`");

        // 4. Pasting Markdown converts into native rich blocks & marks cleanly.
        let mut pasted = new_rich_edit("");
        let md = "## Notes\n- Check `main.rs`\n- Ship **fast**";
        assert!(try_paste_markdown(&mut pasted, md, None));
        assert!(pasted.blocks().contains(&Block::Heading(2)));
        assert!(pasted.blocks().contains(&Block::Bullet(0)));
        assert!(pasted.marks().iter().any(|m| m.mark == Mark::Code));
        assert!(pasted.marks().iter().any(|m| m.mark == Mark::Bold));

        // 5. Soft break inside a bullet serializes as continuation, not a second bullet.
        let soft = TextEdit::from_parts("line one\nline two", vec![], vec![Block::Bullet(0); 2])
            .with_soft_breaks(vec![1]);
        assert_eq!(to_markdown(&soft), "- line one\n  line two");
    }

    #[test]
    fn bare_pr_urls_remain_verbatim_plain_text() {
        let prompt = "Please review https://github.com/t3tools/t3code/pull/3795 carefully.";
        let ed = new_rich_edit(prompt);
        assert_eq!(to_markdown(&ed), prompt);
        let mut target = new_rich_edit("");
        assert!(!try_paste_markdown(&mut target, prompt, None));
    }

    #[test]
    fn shift_enter_then_dash_space_creates_real_bullets_and_serializes_markdown() {
        let shift_enter = KeyEvent {
            key: Key::Enter,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
        };
        let mut ed = new_rich_edit("");
        ed.insert("what the behavior should be:");
        assert!(handle_markdown_key(&mut ed, &shift_enter));
        ed.insert("- ");
        assert!(apply_live_markdown_rules_for_trigger(&mut ed, Some(' ')));
        assert_eq!(ed.current_block(), Block::Bullet(0));
        assert!(
            ed.soft_breaks().is_empty(),
            "bullet after Shift+Enter must NOT carry soft_break"
        );
        ed.insert("first item");

        // Pressing Shift+Enter inside a bullet list starts the next real bullet item.
        assert!(handle_markdown_key(&mut ed, &shift_enter));
        assert_eq!(ed.current_block(), Block::Bullet(0));
        // Even if the user types `- ` out of habit on the new bullet line, absorb it cleanly.
        ed.insert("- ");
        assert!(apply_live_markdown_rules_for_trigger(&mut ed, Some(' ')));
        ed.insert("second item");

        assert!(ed.soft_breaks().is_empty());
        assert_eq!(
            to_markdown(&ed),
            "what the behavior should be:\n- first item\n- second item"
        );

        // Even if a soft-broken line already existed (e.g. programmatically), typing `- ` clears
        // the soft break and turns it into a real bullet item.
        let mut pre_soft =
            TextEdit::from_parts("intro\n- ", vec![], vec![Block::Paragraph, Block::Paragraph])
                .with_soft_breaks(vec![1]);
        pre_soft.set_caret(pre_soft.text.len());
        assert!(apply_live_markdown_rules_for_trigger(&mut pre_soft, Some(' ')));
        pre_soft.insert("bulleted");
        assert!(pre_soft.soft_breaks().is_empty());
        assert_eq!(to_markdown(&pre_soft), "intro\n- bulleted");
    }

    #[test]
    fn code_block_highlight_spans_caches_and_detects_sql_case_insensitively() {
        assert_eq!(infer_code_language("select * from users"), Some("sql"));
        assert_eq!(infer_code_language("  SELECT id FROM t"), Some("sql"));
        assert_eq!(infer_code_language("selector"), None);

        let dark = Kit::neutral(true);
        let light = Kit::neutral(false);
        let ed = TextEdit::from_parts(
            "fn hello() -> u32 { 42 }",
            vec![],
            vec![Block::Code],
        );
        let first = code_block_highlight_spans(&ed, &dark);
        let second = code_block_highlight_spans(&ed, &dark);
        assert!(!first.is_empty());
        assert_eq!(first, second, "cached spans must match uncached spans");
        let light_spans = code_block_highlight_spans(&ed, &light);
        assert!(!light_spans.is_empty());
        assert_ne!(first, light_spans, "theme change must miss cache");
    }
}
