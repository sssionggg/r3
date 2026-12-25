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
    disarm_trailing_marks(&mut ed);
    ed
}

/// Disarms any inherited inline marks at a collapsed caret sitting at the trailing edge of a
/// marked run so subsequent typing returns to plain prose instead of extending the mark.
fn disarm_trailing_marks(edit: &mut TextEdit) {
    if !edit.is_rich() || edit.anchor != edit.focus {
        return;
    }
    let pos = edit.focus;
    for mark in markdown_allowed_marks() {
        if edit.has_mark(&mark) && is_at_mark_trailing_edge(edit, pos, &mark) {
            edit.remove_mark(&mark);
        }
    }
}

fn is_at_mark_trailing_edge(edit: &TextEdit, pos: usize, mark: &Mark) -> bool {
    edit.marks()
        .iter()
        .any(|m| m.mark.same_kind(mark) && m.end == pos && m.start < pos)
        && !edit
            .marks()
            .iter()
            .any(|m| m.mark.same_kind(mark) && m.start <= pos && pos < m.end)
}

fn byte_in_code_mark(edit: &TextEdit, byte: usize) -> bool {
    edit.marks()
        .iter()
        .any(|m| m.mark == Mark::Code && m.start <= byte && byte < m.end)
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

fn format_code_span(chunk: &str) -> String {
    let fence_len = max_backtick_run(chunk) + 1;
    let fence = "`".repeat(fence_len);
    let needs_pad = chunk.starts_with('`')
        || chunk.ends_with('`')
        || (chunk.starts_with(' ') && chunk.ends_with(' ') && !chunk.bytes().all(|b| b == b' '));
    if needs_pad {
        format!("{fence} {chunk} {fence}")
    } else {
        format!("{fence}{chunk}{fence}")
    }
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
    let mut code_fence: Option<String> = None;

    for (idx, para) in paras.iter().enumerate() {
        let is_soft_continuation = soft_breaks.binary_search(&(idx as u32)).is_ok();
        if para.block == Block::Code {
            if code_fence.is_none() {
                let mut max_run = 2usize;
                let mut scan = idx;
                while scan < paras.len() && paras[scan].block == Block::Code {
                    let raw = edit.text.get(paras[scan].range.clone()).unwrap_or("");
                    max_run = max_run.max(max_backtick_run(raw));
                    scan += 1;
                }
                let fence = "`".repeat(max_run + 1);
                out_lines.push(fence.clone());
                code_fence = Some(fence);
            }
            let raw = edit.text.get(para.range.clone()).unwrap_or("");
            out_lines.push(raw.to_owned());
            let next_is_code = paras.get(idx + 1).is_some_and(|p| p.block == Block::Code);
            if !next_is_code && let Some(fence) = code_fence.take() {
                out_lines.push(fence);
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
    let code_ranges: Vec<std::ops::Range<usize>> = edit
        .marks()
        .iter()
        .filter(|m| m.mark == Mark::Code && m.start < pos && m.end > line_range.start)
        .map(|m| m.start.saturating_sub(line_range.start)..m.end.min(pos) - line_range.start)
        .collect();

    // Inline link: `[label](https://...)` or `[label](http://...)`
    if trigger == Some(')')
        && before_caret.ends_with(')')
        && let Some((rel_start, rel_sep, url)) = match_trailing_link(before_caret, &code_ranges)
    {
        let abs_start = line_range.start + rel_start;
        let abs_sep = line_range.start + rel_sep;
        let label_end_after = abs_sep - 1;
        edit.undo_group(|e| {
            // Delete `](url)` first, then `[`, preserving any nested marks inside `label`.
            e.set_selection(abs_sep, pos);
            e.insert("");
            e.set_selection(abs_start, abs_start + 1);
            e.insert("");
            e.set_selection(abs_start, label_end_after);
            e.set_link(Some(&url));
            e.set_caret(label_end_after);
            e.set_link(None);
        });
        return true;
    }

    // Paired delimiters: `**bold**`, `~~strike~~`, `` `code` ``, `*italic*`.
    let inline_match = match trigger {
        Some('*') => match_trailing_delim(before_caret, "**", Mark::Bold, &code_ranges)
            .or_else(|| match_trailing_single_star(before_caret, &code_ranges)),
        Some('~') => match_trailing_delim(before_caret, "~~", Mark::Strike, &code_ranges),
        Some('`') => match_trailing_delim(before_caret, "`", Mark::Code, &code_ranges),
        _ => None,
    };

    if let Some((rel_start, delim_len, mark)) = inline_match {
        let abs_start = line_range.start + rel_start;
        let inner_end_after = pos - 2 * delim_len;
        edit.undo_group(|e| {
            // Delete closing delimiter first, then opening delimiter, so nested marks inside
            // the wrapped span (e.g. `**check `foo` now**`) stay intact.
            e.set_selection(pos - delim_len, pos);
            e.insert("");
            e.set_selection(abs_start, abs_start + delim_len);
            e.insert("");
            e.set_selection(abs_start, inner_end_after);
            e.set_mark(mark.clone());
            e.set_caret(inner_end_after);
            // Disarm the mark at the trailing edge so subsequent typing returns to plain prose.
            if e.has_mark(&mark) {
                e.remove_mark(&mark);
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

    // Exiting inline `Code` at its trailing edge:
    // - Space exits `Mark::Code` and inserts a plain space.
    // - Closing `` ` `` exits `Mark::Code` (and removes any stray unmatched opening `` ` `` right
    //   before the span) instead of inserting a literal backtick inside the code span.
    // - Right arrow at the end of the line steps out of `Mark::Code` without moving lines.
    if !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && edit.anchor == edit.focus
        && edit.current_block() != Block::Code
        && edit.has_mark(&Mark::Code)
    {
        let pos = edit.focus;
        if let Some(code_start) = edit
            .marks()
            .iter()
            .find(|m| m.mark == Mark::Code && m.end == pos && m.start < pos)
            .map(|m| m.start)
            .filter(|_| {
                !edit
                    .marks()
                    .iter()
                    .any(|m| m.mark == Mark::Code && m.start <= pos && pos < m.end)
            })
        {
            if matches!(&ev.key, Key::Text(s) if s == " ") {
                edit.remove_mark(&Mark::Code);
                // Fall through to let Rune insert the Space normally without Mark::Code.
                return false;
            }
            if matches!(&ev.key, Key::Text(s) if s == "`") {
                let line_idx = edit.line_of_byte(pos);
                let line_start = edit.line_range(line_idx).start;
                let stray_open_tick = code_start > line_start
                    && edit.text.as_bytes().get(code_start - 1) == Some(&b'`')
                    && !byte_in_code_mark(edit, code_start - 1)
                    && (code_start < line_start + 2
                        || edit.text.as_bytes().get(code_start - 2) != Some(&b'`'));
                if stray_open_tick {
                    let open_pos = code_start - 1;
                    let new_end = pos - 1;
                    edit.undo_group(|e| {
                        e.set_selection(open_pos, code_start);
                        e.insert("");
                        e.set_caret(new_end);
                        if e.has_mark(&Mark::Code) {
                            e.remove_mark(&Mark::Code);
                        }
                    });
                } else {
                    edit.remove_mark(&Mark::Code);
                }
                return true;
            }
            if ev.key == Key::Right && !ev.mods.shift {
                let line_idx = edit.line_of_byte(pos);
                if pos == edit.line_range(line_idx).end {
                    edit.remove_mark(&Mark::Code);
                    return true;
                }
            }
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

/// Convert pasted plain-text Markdown (or semantic clipboard HTML) into native Rune rich blocks
/// and marks while keeping inline-code editing ergonomic:
/// - When the caret sits inside an unmatched opening `` ` `` on the current line and the paste is
///   single-line plain text without backticks (e.g. a symbol copied from docs or chat whose
///   clipboard carries `<code>...</code>`), paste plain text so the user's closing `` ` `` turns
///   the whole span into inline code cleanly.
/// - Otherwise paste semantic HTML or parsed Markdown as rich content and disarm trailing marks so
///   punctuation or text typed right after the paste doesn't get trapped inside `Mark::Code`.
///
/// Returns `true` when the paste was handled, `false` to let Rune handle plain text natively.
pub fn try_paste_markdown(edit: &mut TextEdit, plain: &str, clipboard_html: Option<&str>) -> bool {
    if !edit.is_rich() || plain.is_empty() || edit.current_block() == Block::Code {
        return false;
    }
    if has_unclosed_plain_backtick_before_caret(edit)
        && !plain.contains(['\n', '\r'])
        && !plain.contains('`')
    {
        edit.paste(plain);
        return true;
    }
    // If clipboard carries semantic rich HTML (from browser/Docs/Slack/Linear/r3 timeline),
    // paste it here so we can disarm trailing inline marks (like `Mark::Code` or `Mark::Link`)
    // immediately after the paste.
    if let Some(html) = clipboard_html
        && has_semantic_rich_html(html)
    {
        edit.paste_html(html, plain);
        disarm_trailing_marks(edit);
        return true;
    }
    if !looks_like_markdown(plain) {
        return false;
    }
    let (parsed_plain, parsed_marks, parsed_blocks) = parse_markdown_to_parts(plain);
    if !plain.contains(['\n', '\r'])
        && !parsed_plain.contains('\n')
        && parsed_blocks.len() == 1
        && parsed_blocks[0] == Block::Paragraph
    {
        // Splice single-line inline Markdown directly so exact leading/trailing/multiple ASCII
        // spaces survive without HTML whitespace collapsing.
        edit.undo_group(|e| {
            let (a, b) = e.range();
            if a < b {
                e.set_selection(a, b);
                e.insert("");
            }
            for m in markdown_allowed_marks() {
                if e.has_mark(&m) {
                    e.remove_mark(&m);
                }
            }
            e.insert(&parsed_plain);
            for mr in &parsed_marks {
                e.set_selection(a + mr.start, a + mr.end);
                e.set_mark(mr.mark.clone());
            }
            e.set_caret(a + parsed_plain.len());
            disarm_trailing_marks(e);
        });
        return true;
    }
    let html = markdown_to_safe_html(plain);
    edit.paste_html(&html, plain);
    disarm_trailing_marks(edit);
    true
}

fn has_unclosed_plain_backtick_before_caret(edit: &TextEdit) -> bool {
    if edit.current_block() == Block::Code || edit.has_mark(&Mark::Code) {
        return false;
    }
    let (a, _) = edit.range();
    let line_idx = edit.line_of_byte(a);
    let line_start = edit.line_range(line_idx).start;
    if a <= line_start {
        return false;
    }
    let bytes = edit.text.as_bytes();
    let mut single_ticks = 0usize;
    let mut i = line_start;
    while i < a {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < a && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == 1 && !byte_in_code_mark(edit, run_start) {
                single_ticks += 1;
            }
        } else {
            i += 1;
        }
    }
    single_ticks % 2 == 1
}

fn has_semantic_rich_html(html: &str) -> bool {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'/' {
                i = j + 1;
                continue;
            }
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j > start
                && j < bytes.len()
                && (matches!(bytes[j], b'>' | b'/') || bytes[j].is_ascii_whitespace())
            {
                let tag = &html[start..j];
                if [
                    "b",
                    "strong",
                    "i",
                    "em",
                    "code",
                    "pre",
                    "ul",
                    "ol",
                    "li",
                    "blockquote",
                    "h1",
                    "h2",
                    "h3",
                    "h4",
                    "h5",
                    "h6",
                    "del",
                    "s",
                    "strike",
                    "a",
                ]
                .iter()
                .any(|&semantic| tag.eq_ignore_ascii_case(semantic))
                {
                    return true;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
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
                let start = i;
                while i < paras.len()
                    && matches!(paras[i].block, Block::Bullet(_) | Block::Numbered(_))
                {
                    i += 1;
                }
                render_nested_list_html(
                    &mut out,
                    paras[start..i].iter().map(|p| {
                        let (is_bullet, level) = match p.block {
                            Block::Bullet(lv) => (true, lv),
                            Block::Numbered(lv) => (false, lv),
                            _ => unreachable!(),
                        };
                        (
                            is_bullet,
                            level,
                            render_inline_html(&temp.text, p.range.start, p.range.end, all_marks),
                        )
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

fn render_nested_list_html(
    out: &mut String,
    items: impl IntoIterator<Item = (bool, u8, String)>,
) {
    // Each entry tracks whether the open list tag at that nesting depth is `ul` (true) or `ol`.
    let mut stack: Vec<bool> = Vec::new();
    let tag_for = |is_bullet: bool| if is_bullet { "ul" } else { "ol" };
    for (is_bullet, level, body) in items {
        let target_depth = (level as usize) + 1;
        while stack.len() > target_depth {
            let old = stack.pop().unwrap();
            out.push_str("</li></");
            out.push_str(tag_for(old));
            out.push('>');
        }
        if stack.len() == target_depth {
            if stack.last().copied() != Some(is_bullet) {
                let old = stack.pop().unwrap();
                out.push_str("</li></");
                out.push_str(tag_for(old));
                out.push('>');
                stack.push(is_bullet);
                out.push('<');
                out.push_str(tag_for(is_bullet));
                out.push_str("><li>");
            } else {
                out.push_str("</li><li>");
            }
        } else {
            while stack.len() < target_depth {
                stack.push(is_bullet);
                out.push('<');
                out.push_str(tag_for(is_bullet));
                out.push('>');
                if stack.len() < target_depth {
                    out.push_str("<li>");
                }
            }
            out.push_str("<li>");
        }
        out.push_str(&body);
    }
    while let Some(old) = stack.pop() {
        out.push_str("</li></");
        out.push_str(tag_for(old));
        out.push('>');
    }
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
        }
        if m.strike {
            piece = format!("<del>{piece}</del>");
        }
        if m.italic {
            piece = format!("<i>{piece}</i>");
        }
        if m.bold {
            piece = format!("<b>{piece}</b>");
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

fn offset_in_ranges(offset: usize, ranges: &[std::ops::Range<usize>]) -> bool {
    ranges.iter().any(|r| r.start <= offset && offset < r.end)
}

fn match_trailing_delim(
    line: &str,
    delim: &str,
    mark: Mark,
    code_ranges: &[std::ops::Range<usize>],
) -> Option<(usize, usize, Mark)> {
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
    let mut search_end = before_close.len();
    while let Some(open_pos) = before_close[..search_end].rfind(delim) {
        if offset_in_ranges(open_pos, code_ranges) {
            search_end = open_pos;
            continue;
        }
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
        return Some((open_pos, delim.len(), mark));
    }
    None
}

fn match_trailing_single_star(
    line: &str,
    code_ranges: &[std::ops::Range<usize>],
) -> Option<(usize, usize, Mark)> {
    if !line.ends_with('*') || line.ends_with("**") || line.len() < 3 {
        return None;
    }
    let before_close = &line[..line.len() - 1];
    let bytes = before_close.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == b'*' {
            if offset_in_ranges(i, code_ranges) {
                continue;
            }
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
                return Some((i, 1, Mark::Italic));
            }
            break;
        }
    }
    None
}

fn match_trailing_link(
    line: &str,
    code_ranges: &[std::ops::Range<usize>],
) -> Option<(usize, usize, String)> {
    let inner_end = line.len().checked_sub(1)?;
    if !line.ends_with(')') {
        return None;
    }
    let mut sep_end = inner_end;
    let sep = loop {
        let pos = line[..sep_end].rfind("](")?;
        if offset_in_ranges(pos, code_ranges) || offset_in_ranges(pos + 1, code_ranges) {
            sep_end = pos;
            continue;
        }
        break pos;
    };
    let url = &line[sep + 2..inner_end];
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.contains(char::is_whitespace)
    {
        return None;
    }
    let mut open_end = sep;
    let open = loop {
        let pos = line[..open_end].rfind('[')?;
        if offset_in_ranges(pos, code_ranges) {
            open_end = pos;
            continue;
        }
        break pos;
    };
    let label = &line[open + 1..sep];
    if label.is_empty() || label.contains('[') || label.contains(']') {
        return None;
    }
    Some((open, sep, url.to_owned()))
}

fn parse_fence_open(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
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
    // Per CommonMark §4.5, backtick fence info strings cannot contain backticks.
    if fc == b'`' && info.contains('`') {
        return None;
    }
    Some((fc, fence_len))
}

fn is_fence_close(line: &str, fc: u8, open_len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return false;
    }
    let close_len = trimmed.bytes().take_while(|&b| b == fc).count();
    close_len >= open_len && trimmed[close_len..].trim().is_empty()
}

fn parse_markdown_to_parts(input: &str) -> (String, Vec<MarkRange>, Vec<Block>) {
    let mut out_text = String::with_capacity(input.len());
    let mut marks: Vec<MarkRange> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut open_fence: Option<(u8, usize)> = None;

    let raw_lines: Vec<&str> = input.split('\n').collect();
    let mut idx = 0;
    while idx < raw_lines.len() {
        let raw = raw_lines[idx].strip_suffix('\r').unwrap_or(raw_lines[idx]);
        if let Some((fc, fence_len)) = open_fence {
            if is_fence_close(raw, fc, fence_len) {
                open_fence = None;
                idx += 1;
                continue;
            }
            if !blocks.is_empty() {
                out_text.push('\n');
            }
            out_text.push_str(raw);
            blocks.push(Block::Code);
            idx += 1;
            continue;
        }
        if idx + 1 < raw_lines.len()
            && let Some(fence) = parse_fence_open(raw)
        {
            open_fence = Some(fence);
            idx += 1;
            continue;
        }

        if !blocks.is_empty() {
            out_text.push('\n');
        }
        let trimmed = raw.trim();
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
    // Blockquote `> ` or empty `>`
    if line == ">" {
        return (Block::Quote, "");
    }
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

const MAX_INLINE_DEPTH: u8 = 8;

/// Match a CommonMark §6.1 backtick code span starting at `src.as_bytes()[start] == b'`'`.
/// Returns `(decoded_inner, end_byte_exclusive)` when a matching closing backtick run of exact
/// length exists.
fn match_code_span_at(src: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'`') {
        return None;
    }
    let mut open_end = start;
    while open_end < bytes.len() && bytes[open_end] == b'`' {
        open_end += 1;
    }
    let open_len = open_end - start;
    let mut j = open_end;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run_start = j;
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            if j - run_start == open_len {
                let raw_inner = &src[open_end..run_start];
                let inner = if raw_inner.len() >= 2
                    && raw_inner.starts_with(' ')
                    && raw_inner.ends_with(' ')
                    && !raw_inner.bytes().all(|b| b == b' ')
                {
                    &raw_inner[1..raw_inner.len() - 1]
                } else {
                    raw_inner
                };
                if !inner.is_empty() {
                    return Some((inner, j));
                }
                return None;
            }
        } else {
            j += 1;
        }
    }
    None
}

/// Find the closing delimiter `delim` (`**` or `~~`) in `src[content_start..]`, skipping over
/// backtick code spans. For `**`, when a `***` run ends the match, take its last two `*` so
/// `***bold italic***` leaves `*bold italic*` for the inner recursive parse.
fn find_closing_paired_delim(src: &str, content_start: usize, delim: &str) -> Option<usize> {
    let bytes = src.as_bytes();
    let dbytes = delim.as_bytes();
    let dlen = dbytes.len();
    let mut j = content_start;
    while j + dlen <= bytes.len() {
        if bytes[j] == b'`' {
            if let Some((_, code_end)) = match_code_span_at(src, j) {
                j = code_end;
                continue;
            }
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            continue;
        }
        if &bytes[j..j + dlen] == dbytes {
            let close_pos = if delim == "**"
                && j + 3 <= bytes.len()
                && bytes[j + 2] == b'*'
                && bytes.get(j + 3) != Some(&b'*')
            {
                j + 1
            } else {
                j
            };
            let inner = &src[content_start..close_pos];
            if !inner.is_empty()
                && !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
            {
                return Some(close_pos);
            }
        }
        if let Some(ch) = src[j..].chars().next() {
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    None
}

fn find_closing_single_star(src: &str, content_start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut j = content_start;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            if let Some((_, code_end)) = match_code_span_at(src, j) {
                j = code_end;
                continue;
            }
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            continue;
        }
        if bytes[j] == b'*' {
            let prev_star = j > content_start && bytes[j - 1] == b'*';
            let next_star = bytes.get(j + 1) == Some(&b'*');
            if !prev_star && !next_star {
                let inner = &src[content_start..j];
                if !inner.is_empty()
                    && !inner.starts_with(char::is_whitespace)
                    && !inner.ends_with(char::is_whitespace)
                {
                    return Some(j);
                }
            }
        }
        if let Some(ch) = src[j..].chars().next() {
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    None
}

fn find_link_at(src: &str, start: usize) -> Option<(&str, &str, usize)> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut j = start + 1;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            if let Some((_, code_end)) = match_code_span_at(src, j) {
                j = code_end;
                continue;
            }
            while j < bytes.len() && bytes[j] == b'`' {
                j += 1;
            }
            continue;
        }
        if bytes[j] == b'[' {
            return None;
        }
        if bytes[j] == b']' && bytes.get(j + 1) == Some(&b'(') {
            let label = &src[start + 1..j];
            if label.is_empty() {
                return None;
            }
            let url_start = j + 2;
            let close_paren = src[url_start..].find(')')?;
            let url = &src[url_start..url_start + close_paren];
            if (url.starts_with("https://") || url.starts_with("http://"))
                && !url.contains(char::is_whitespace)
            {
                return Some((label, url, url_start + close_paren + 1));
            }
            return None;
        }
        if let Some(ch) = src[j..].chars().next() {
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    None
}

fn try_parse_paired_delim(
    src: &str,
    i: usize,
    delim: &str,
    mark: Mark,
    depth: u8,
    out: &mut String,
    marks: &mut Vec<MarkRange>,
) -> Option<usize> {
    let dlen = delim.len();
    if !src[i..].starts_with(delim) || !is_valid_opening_boundary(src, i) {
        return None;
    }
    let content_start = i + dlen;
    let close_pos = find_closing_paired_delim(src, content_start, delim)?;
    let inner = &src[content_start..close_pos];
    let start = out.len();
    parse_inline_markdown_inner(inner, depth + 1, out, marks);
    if out.len() > start {
        marks.push(MarkRange::new(start..out.len(), mark));
    }
    Some(close_pos + dlen)
}

fn parse_inline_markdown(src: &str, out: &mut String, marks: &mut Vec<MarkRange>) {
    parse_inline_markdown_inner(src, 0, out, marks);
}

fn parse_inline_markdown_inner(
    src: &str,
    depth: u8,
    out: &mut String,
    marks: &mut Vec<MarkRange>,
) {
    if depth >= MAX_INLINE_DEPTH {
        out.push_str(src);
        return;
    }
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut after_code_span = false;
    while i < bytes.len() {
        // Unescape `` \` `` sequences emitted solely to separate literal backticks from an
        // adjacent code span (leaving shell/regex backslashes everywhere else untouched).
        if bytes[i] == b'\\' && bytes.get(i + 1) == Some(&b'`') {
            if after_code_span {
                out.push('`');
                i += 2;
                continue;
            }
            // Look ahead past consecutive `\` `` ` `` pairs to see if a real code span follows.
            let mut look = i;
            while look + 1 < bytes.len() && bytes[look] == b'\\' && bytes[look + 1] == b'`' {
                look += 2;
            }
            if match_code_span_at(src, look).is_some() {
                while i < look {
                    out.push('`');
                    i += 2;
                }
                continue;
            }
        }
        // Inline code: CommonMark single- or multi-backtick code span.
        if bytes[i] == b'`' {
            if let Some((inner, next_i)) = match_code_span_at(src, i) {
                let start = out.len();
                out.push_str(inner);
                let end = out.len();
                marks.push(MarkRange::new(start..end, Mark::Code));
                i = next_i;
                after_code_span = true;
                continue;
            }
            // No matching closer: emit the whole backtick run literally per CommonMark §6.1.
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            out.push_str(&src[run_start..i]);
            after_code_span = false;
            continue;
        }
        after_code_span = false;
        // Bold (`**text**`) and strikethrough (`~~text~~`)
        if let Some(next_i) = try_parse_paired_delim(src, i, "**", Mark::Bold, depth, out, marks)
            .or_else(|| try_parse_paired_delim(src, i, "~~", Mark::Strike, depth, out, marks))
        {
            i = next_i;
            continue;
        }
        // Italic: `*text*` (single star, with word boundary check so `2*3*4` stays literal)
        if bytes[i] == b'*'
            && !src[i..].starts_with("**")
            && is_valid_opening_boundary(src, i)
            && let Some(close_pos) = find_closing_single_star(src, i + 1)
        {
            let inner = &src[i + 1..close_pos];
            let start = out.len();
            parse_inline_markdown_inner(inner, depth + 1, out, marks);
            if out.len() > start {
                marks.push(MarkRange::new(start..out.len(), Mark::Italic));
            }
            i = close_pos + 1;
            continue;
        }
        // Link: `[label](https://...)`
        if bytes[i] == b'['
            && let Some((label, url, next_i)) = find_link_at(src, i)
        {
            let start = out.len();
            parse_inline_markdown_inner(label, depth + 1, out, marks);
            if out.len() > start {
                marks.push(MarkRange::new(start..out.len(), Mark::Link(url.to_owned())));
            }
            i = next_i;
            continue;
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum OuterMark<'a> {
    Link(&'a str),
    Bold,
    Italic,
    Strike,
}

impl OuterMark<'_> {
    fn priority(self) -> u8 {
        match self {
            OuterMark::Link(_) => 0,
            OuterMark::Bold => 1,
            OuterMark::Italic => 2,
            OuterMark::Strike => 3,
        }
    }

    fn open_str(self) -> &'static str {
        match self {
            OuterMark::Link(_) => "[",
            OuterMark::Bold => "**",
            OuterMark::Italic => "*",
            OuterMark::Strike => "~~",
        }
    }

    fn write_close(self, out: &mut String) {
        match self {
            OuterMark::Link(url) => {
                out.push_str("](");
                out.push_str(url);
                out.push(')');
            }
            OuterMark::Bold => out.push_str("**"),
            OuterMark::Italic => out.push('*'),
            OuterMark::Strike => out.push_str("~~"),
        }
    }
}

fn active_outer_marks<'a>(m: &ActiveMarks<'a>) -> Vec<OuterMark<'a>> {
    let mut out = Vec::with_capacity(4);
    if let Some(url) = m.link {
        out.push(OuterMark::Link(url));
    }
    if m.bold {
        out.push(OuterMark::Bold);
    }
    if m.italic {
        out.push(OuterMark::Italic);
    }
    if m.strike {
        out.push(OuterMark::Strike);
    }
    out
}

fn mark_end_run(runs: &[(&str, ActiveMarks<'_>)], from: usize, mark: OuterMark<'_>) -> usize {
    let mut end = from;
    while end < runs.len() {
        let m = &runs[end].1;
        let has = match mark {
            OuterMark::Link(u) => m.link == Some(u),
            OuterMark::Bold => m.bold,
            OuterMark::Italic => m.italic,
            OuterMark::Strike => m.strike,
        };
        if !has {
            break;
        }
        end += 1;
    }
    end
}

fn escape_trailing_backticks(out: &mut String) {
    let tick_count = out.bytes().rev().take_while(|&b| b == b'`').count();
    if tick_count == 0 {
        return;
    }
    out.truncate(out.len() - tick_count);
    for _ in 0..tick_count {
        out.push_str("\\`");
    }
}

fn push_with_escaped_leading_backticks(out: &mut String, s: &str) {
    let tick_count = s.bytes().take_while(|&b| b == b'`').count();
    for _ in 0..tick_count {
        out.push_str("\\`");
    }
    out.push_str(&s[tick_count..]);
}

fn serialize_inline_range(text: &str, start: usize, end: usize, marks: &[MarkRange]) -> String {
    if start >= end {
        return String::new();
    }
    let mut runs: Vec<(&str, ActiveMarks<'_>)> = Vec::new();
    for_each_marked_run(text, start, end, marks, |chunk, m| {
        runs.push((chunk, m));
    });
    if runs.is_empty() {
        return String::new();
    }
    if runs.iter().all(|(_, m)| {
        !m.bold && !m.italic && !m.strike && !m.code && m.link.is_none()
    }) {
        return text.get(start..end).unwrap_or("").to_owned();
    }

    let mut out = String::with_capacity(end - start + 16);
    let mut stack: Vec<OuterMark<'_>> = Vec::with_capacity(4);
    let mut prev_was_non_code_text = false;
    let mut just_closed_code = false;

    for idx in 0..runs.len() {
        let (chunk, ref m) = runs[idx];
        let want = active_outer_marks(m);

        // Close any open marks that end before this run (popping nested ones above them too).
        if let Some(first_ending) = stack.iter().position(|om| !want.contains(om)) {
            while stack.len() > first_ending {
                let closing = stack.pop().unwrap();
                closing.write_close(&mut out);
                prev_was_non_code_text = false;
                just_closed_code = false;
            }
        }

        let is_plain_run = !m.code && want.is_empty();
        if is_plain_run {
            if just_closed_code {
                push_with_escaped_leading_backticks(&mut out, chunk);
            } else {
                out.push_str(chunk);
            }
            prev_was_non_code_text = true;
            just_closed_code = false;
            continue;
        }

        // Emphasis-only marks (`Bold`, `Italic`, `Strike`) cannot have whitespace directly inside
        // their opening/closing delimiters in CommonMark. When an emphasis span begins or ends
        // with spaces, emit those spaces outside the delimiters.
        let mut to_open: Vec<OuterMark<'_>> = want
            .iter()
            .copied()
            .filter(|om| !stack.contains(om))
            .collect();
        to_open.sort_by(|&a, &b| {
            mark_end_run(&runs, idx, b)
                .cmp(&mark_end_run(&runs, idx, a))
                .then_with(|| a.priority().cmp(&b.priority()))
        });

        let is_emphasis = |om: &OuterMark<'_>| {
            matches!(om, OuterMark::Bold | OuterMark::Italic | OuterMark::Strike)
        };
        let opening_emphasis_only =
            !to_open.is_empty() && !m.code && to_open.iter().all(is_emphasis);
        let closing_emphasis_only = !m.code
            && stack.iter().chain(to_open.iter()).all(is_emphasis)
            && stack
                .iter()
                .chain(to_open.iter())
                .all(|&om| mark_end_run(&runs, idx, om) == idx + 1);

        let (lead_ws, rest) = if opening_emphasis_only {
            let trimmed_start = chunk.trim_start_matches(char::is_whitespace);
            let lead_len = chunk.len() - trimmed_start.len();
            if trimmed_start.is_empty() {
                if closing_emphasis_only {
                    while let Some(closing) = stack.pop() {
                        closing.write_close(&mut out);
                    }
                }
                if just_closed_code {
                    push_with_escaped_leading_backticks(&mut out, chunk);
                } else {
                    out.push_str(chunk);
                }
                prev_was_non_code_text = true;
                just_closed_code = false;
                continue;
            }
            (&chunk[..lead_len], trimmed_start)
        } else {
            ("", chunk)
        };

        let (core, trail_ws) = if closing_emphasis_only {
            let trimmed_end = rest.trim_end_matches(char::is_whitespace);
            let trail_len = rest.len() - trimmed_end.len();
            (trimmed_end, &rest[rest.len() - trail_len..])
        } else {
            (rest, "")
        };

        if !lead_ws.is_empty() {
            out.push_str(lead_ws);
            prev_was_non_code_text = true;
            just_closed_code = false;
        }

        if core.is_empty() && !trail_ws.is_empty() {
            while let Some(closing) = stack.pop() {
                closing.write_close(&mut out);
            }
            out.push_str(trail_ws);
            prev_was_non_code_text = true;
            just_closed_code = false;
            continue;
        }

        for om in to_open {
            out.push_str(om.open_str());
            stack.push(om);
            prev_was_non_code_text = false;
            just_closed_code = false;
        }

        if m.code {
            if prev_was_non_code_text {
                escape_trailing_backticks(&mut out);
            }
            out.push_str(&format_code_span(core));
            prev_was_non_code_text = false;
            just_closed_code = true;
        } else {
            if just_closed_code {
                push_with_escaped_leading_backticks(&mut out, core);
            } else {
                out.push_str(core);
            }
            prev_was_non_code_text = !core.is_empty();
            just_closed_code = false;
        }

        if !trail_ws.is_empty() {
            while let Some(closing) = stack.pop() {
                closing.write_close(&mut out);
            }
            out.push_str(trail_ws);
            prev_was_non_code_text = true;
            just_closed_code = false;
        }
    }

    while let Some(closing) = stack.pop() {
        closing.write_close(&mut out);
    }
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

    #[test]
    fn pasting_html_code_inside_typed_backticks_and_exiting_code_produces_clean_markdown() {
        // Exact reproducer: type opening `` ` ``, paste an inline-code symbol whose clipboard
        // carries `<code>...</code>` (e.g. copied from docs or an r3 message), then close with
        // `` `? `` and keep typing.
        let mut ed = new_rich_edit("");
        ed.insert("can we build a service that replicate `");
        assert!(try_paste_markdown(
            &mut ed,
            "getRecentPrioritizationFees",
            Some("<p><code>getRecentPrioritizationFees</code></p>"),
        ));
        assert_eq!(ed.text, "can we build a service that replicate `getRecentPrioritizationFees");
        assert!(ed.marks().is_empty(), "inside open backtick, paste stays plain until closing `");

        ed.insert("`");
        assert!(apply_live_markdown_rules_for_trigger(&mut ed, Some('`')));
        assert!(!ed.has_mark(&Mark::Code), "mark disarms after closing backtick");
        ed.insert("? that will save 500-950 RPS?");
        assert_eq!(
            to_markdown(&ed),
            "can we build a service that replicate `getRecentPrioritizationFees`? that will save 500-950 RPS?"
        );

        // Pasting `<code>` directly (without a leading backtick) keeps `Mark::Code` AND disarms
        // it at the caret so trailing punctuation stays outside inline code.
        let mut direct = new_rich_edit("");
        direct.insert("replicate ");
        assert!(try_paste_markdown(
            &mut direct,
            "getRecentPrioritizationFees",
            Some("<code>getRecentPrioritizationFees</code>"),
        ));
        assert!(!direct.has_mark(&Mark::Code));
        direct.insert("? yes");
        assert_eq!(
            to_markdown(&direct),
            "replicate `getRecentPrioritizationFees`? yes"
        );

        // Pasting plain Markdown inline code also disarms `Mark::Code` and preserves leading space.
        let mut md_paste = new_rich_edit("");
        md_paste.insert("replicate");
        assert!(try_paste_markdown(
            &mut md_paste,
            " `getRecentPrioritizationFees`",
            None,
        ));
        assert!(!md_paste.has_mark(&Mark::Code));
        md_paste.insert("?");
        assert_eq!(
            to_markdown(&md_paste),
            "replicate `getRecentPrioritizationFees`?"
        );

        // Pasting plain Markdown inline code after an already-typed opening `` ` `` then typing
        // closing `` ` `` absorbs both backticks cleanly.
        let mut double_wrap = new_rich_edit("");
        double_wrap.insert("replicate `");
        assert!(try_paste_markdown(
            &mut double_wrap,
            "`getRecentPrioritizationFees`",
            None,
        ));
        double_wrap.insert("`");
        assert!(apply_live_markdown_rules_for_trigger(&mut double_wrap, Some('`')));
        double_wrap.insert("?");
        assert_eq!(
            to_markdown(&double_wrap),
            "replicate `getRecentPrioritizationFees`?"
        );
    }

    #[test]
    fn exiting_inline_code_with_backtick_right_arrow_or_draft_reload() {
        // Reloading a draft ending in inline code disarms `Mark::Code` at the caret.
        let mut reloaded = new_rich_edit("check `foo`");
        assert!(!reloaded.has_mark(&Mark::Code));
        reloaded.insert("?");
        assert_eq!(to_markdown(&reloaded), "check `foo`?");

        // Navigating back to the end of `Mark::Code` arms inheritance; pressing `` ` `` exits
        // `Mark::Code` instead of trapping a literal backtick inside it.
        let mut nav = new_rich_edit("check `foo`");
        nav.set_caret(nav.text.len());
        assert!(nav.has_mark(&Mark::Code));
        let tick = KeyEvent {
            key: Key::Text("`".to_owned()),
            mods: Mods::default(),
        };
        assert!(handle_markdown_key(&mut nav, &tick));
        assert!(!nav.has_mark(&Mark::Code));
        nav.insert("?");
        assert_eq!(to_markdown(&nav), "check `foo`?");

        // If a stray unmatched plain `` ` `` sits right before `Mark::Code` and the user presses
        // `` ` `` at the trailing edge, clean up the stray opening backtick and exit `Mark::Code`.
        let mut stray = TextEdit::from_parts(
            "use `foo",
            vec![MarkRange::new(5..8, Mark::Code)],
            vec![Block::Paragraph],
        )
        .allow_marks(markdown_allowed_marks());
        stray.set_caret(stray.text.len());
        assert!(handle_markdown_key(&mut stray, &tick));
        assert!(!stray.has_mark(&Mark::Code));
        stray.insert("?");
        assert_eq!(to_markdown(&stray), "use `foo`?");

        // Pressing Right at the end of the line steps out of `Mark::Code`.
        let mut arrow = new_rich_edit("check `foo`");
        arrow.set_caret(arrow.text.len());
        assert!(arrow.has_mark(&Mark::Code));
        let right = KeyEvent {
            key: Key::Right,
            mods: Mods::default(),
        };
        assert!(handle_markdown_key(&mut arrow, &right));
        assert!(!arrow.has_mark(&Mark::Code));
        arrow.insert("!");
        assert_eq!(to_markdown(&arrow), "check `foo`!");
    }

    #[test]
    fn commonmark_code_spans_backticks_and_adjacent_ticks_round_trip() {
        // Multi-backtick code spans parse and round-trip cleanly.
        for (input, expected_text, expected_md) in [
            ("`` a`b ``", "a`b", "``a`b``"),
            ("```a``b```", "a``b", "```a``b```"),
            ("`` ` ``", "`", "`` ` ``"),
            ("`  foo  `", " foo ", "`  foo  `"),
            ("check ```inline``` here", "check inline here", "check `inline` here"),
        ] {
            let ed = new_rich_edit(input);
            assert_eq!(ed.text, expected_text, "parse failed for {input:?}");
            assert!(ed.marks().iter().any(|m| m.mark == Mark::Code));
            let serialized = to_markdown(&ed);
            assert_eq!(serialized, expected_md, "serialize failed for {input:?}");
            let round = new_rich_edit(&serialized);
            assert_eq!(round.text, ed.text, "round-trip text mismatch for {input:?}");
            assert_eq!(round.marks(), ed.marks(), "round-trip marks mismatch for {input:?}");
        }

        // Plain backtick immediately adjacent to a `Mark::Code` span is backslash-escaped so it
        // never merges into an invalid opening/closing backtick run, and round-trips cleanly.
        let adj = TextEdit::from_parts(
            "x `foo`?` y",
            vec![MarkRange::new(3..8, Mark::Code)],
            vec![Block::Paragraph],
        )
        .allow_marks(markdown_allowed_marks());
        let md = to_markdown(&adj);
        assert_eq!(md, "x \\```foo`?``\\` y");
        let reparsed = new_rich_edit(&md);
        assert_eq!(reparsed.text, "x `foo`?` y");
        assert_eq!(reparsed.marks(), adj.marks());

        // Plain shell backslashes without an adjacent code span stay untouched.
        let shell = "echo \\`date\\` and C:\\foo\\*bar";
        let sh_ed = new_rich_edit(shell);
        assert_eq!(to_markdown(&sh_ed), shell);
    }

    #[test]
    fn live_triggers_ignore_code_spans_and_preserve_nested_marks() {
        // Typing `**` later on a line must never match `**` inside an earlier `Mark::Code`.
        let mut ed = new_rich_edit("");
        ed.insert("`**kwargs`");
        assert!(apply_live_markdown_rules_for_trigger(&mut ed, Some('`')));
        assert_eq!(ed.text, "**kwargs");
        ed.insert(" and**");
        assert!(!apply_live_markdown_rules_for_trigger(&mut ed, Some('*')));
        assert_eq!(to_markdown(&ed), "`**kwargs` and**");

        // Wrapping text containing inline code in bold preserves the nested `Mark::Code` and
        // serializes as valid nested CommonMark (`**check `foo` now**`).
        let mut nested = new_rich_edit("");
        nested.insert("**check `foo`");
        assert!(apply_live_markdown_rules_for_trigger(&mut nested, Some('`')));
        nested.insert(" now**");
        assert!(apply_live_markdown_rules_for_trigger(&mut nested, Some('*')));
        assert_eq!(nested.text, "check foo now");
        assert!(nested.marks().iter().any(|m| m.mark == Mark::Bold && m.start == 0 && m.end == 13));
        assert!(nested.marks().iter().any(|m| m.mark == Mark::Code && m.start == 6 && m.end == 9));
        assert_eq!(to_markdown(&nested), "**check `foo` now**");

        // Nested Markdown parses and round-trips (`**`code`**`, `***bold italic***`, links).
        for sample in [
            "**check `foo` now**",
            "**`code`**",
            "***bold italic***",
            "[**bold** and `code`](https://t3.codes)",
        ] {
            let parsed = new_rich_edit(sample);
            assert_eq!(to_markdown(&parsed), sample, "nested round-trip failed for {sample}");
        }

        // Bold selection with leading/trailing spaces moves spaces outside `**`.
        let spaced = TextEdit::from_parts(
            "hello world ",
            vec![MarkRange::new(5..12, Mark::Bold)],
            vec![Block::Paragraph],
        )
        .allow_marks(markdown_allowed_marks());
        assert_eq!(to_markdown(&spaced), "hello **world** ");
    }

    #[test]
    fn fences_nested_lists_empty_quotes_and_wrapper_html_work_properly() {
        // Inline triple backticks followed by another line must NOT open a fenced code block.
        let inline_ticks = "```foo```\nsecond line";
        let ed = new_rich_edit(inline_ticks);
        assert_eq!(ed.blocks(), &[Block::Paragraph, Block::Paragraph]);
        assert_eq!(ed.text, "foo\nsecond line");
        assert_eq!(to_markdown(&ed), "`foo`\nsecond line");

        // Fenced block containing ``` inside uses a 4-backtick fence and doesn't close early.
        let four_fence = "````md\n```rust\nlet x = 1;\n```\n````";
        let fenced = new_rich_edit(four_fence);
        assert!(fenced.blocks().iter().all(|b| *b == Block::Code));
        assert_eq!(fenced.text, "```rust\nlet x = 1;\n```");
        assert_eq!(to_markdown(&fenced), "````\n```rust\nlet x = 1;\n```\n````");

        // Nested lists preserve indentation levels on Markdown paste.
        let mut pasted = new_rich_edit("");
        let nested_list = "- top\n  - child\n    - grand\n- back";
        assert!(try_paste_markdown(&mut pasted, nested_list, None));
        assert_eq!(
            pasted.blocks(),
            &[
                Block::Bullet(0),
                Block::Bullet(1),
                Block::Bullet(2),
                Block::Bullet(0),
            ]
        );
        assert_eq!(to_markdown(&pasted), nested_list);

        // Browser wrapper HTML (`<html><body><p>...<br>...</p></body></html>`) without semantic
        // formatting tags does NOT block Markdown parsing on paste.
        let mut from_browser = new_rich_edit("");
        assert!(try_paste_markdown(
            &mut from_browser,
            "## Title\n- item `one`",
            Some("<html><body><p>## Title<br>- item `one`</p></body></html>"),
        ));
        assert_eq!(from_browser.blocks(), &[Block::Heading(2), Block::Bullet(0)]);
        assert_eq!(to_markdown(&from_browser), "## Title\n- item `one`");

        // Multi-paragraph blockquote with empty `>` line round-trips.
        let quote = "> first\n>\n> second";
        let q_ed = new_rich_edit(quote);
        assert_eq!(q_ed.blocks(), &[Block::Quote, Block::Quote, Block::Quote]);
        assert_eq!(to_markdown(&q_ed), quote);
    }
}
