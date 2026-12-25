#![forbid(unsafe_code)]

//! Finds web addresses and file names in what a terminal shows. Follows `links.ts` in T3 Code's
//! terminal package: it reads how paths are written, not which program printed them.

use std::ops::Range;

use crate::app::{ParsedFileLink, parse_markdown_file_link};

/// A link on a line of the terminal, `span` being its place in the characters of the line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLink {
    pub span: Range<usize>,
    pub what: LinkText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkText {
    Url(String),
    /// `sure` when it can only be meant as a file. Otherwise it may be a word, or a branch like
    /// `origin/main`, and is a link only if there is such a file.
    File { file: ParsedFileLink, sure: bool },
}

fn is_word(c: char) -> bool {
    // Persian and other scripts join letters with zero-width characters.
    c.is_alphanumeric() || matches!(c, '_' | '\u{200C}' | '\u{200D}' | '\u{300}'..='\u{36F}')
}

/// What a path may start with, and its first folder consist of.
fn is_first(c: char) -> bool {
    is_word(c) || matches!(c, '.' | '~' | '@' | '$' | '+' | '-')
}

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '\\')
}

/// Punctuation after an address belongs to the sentence around it.
fn trim_sentence(line: &[char], start: usize, mut end: usize) -> usize {
    while end > start && matches!(line[end - 1], '.' | ',' | ':' | ';' | '!' | '?' | '*') {
        end -= 1;
    }
    end
}

fn starts_with(line: &[char], at: usize, prefix: &str) -> bool {
    let mut rest = line[at..].iter();
    prefix.chars().all(|p| rest.next().is_some_and(|c| c.eq_ignore_ascii_case(&p)))
}

fn text(line: &[char], span: Range<usize>) -> String {
    line[span].iter().collect()
}

/// The end of a web address that starts at `start`.
fn url_end(line: &[char], start: usize) -> usize {
    /// Up to the bracket that closes the one at `open`, with neither another one nor a space inside.
    fn closed(line: &[char], open: usize) -> Option<usize> {
        let close = if line[open] == '(' { ')' } else { ']' };
        let inside = line[open + 1..].iter();
        let len = inside.take_while(|c| !matches!(c, '(' | ')' | '[' | ']') && !c.is_whitespace()).count();
        let end = open + 1 + len;
        (line.get(end) == Some(&close)).then_some(end + 1)
    }
    let mut end = start;
    while let Some(&c) = line.get(end) {
        end = match c {
            '(' | '[' => match closed(line, end) {
                Some(after) => after,
                None => break,
            },
            c if is_word(c) || "-.~:/?#@!$&*+,;=%".contains(c) => end + 1,
            _ => break,
        };
    }
    trim_sentence(line, start, end)
}

fn urls(line: &[char], cursor: Option<usize>) -> Vec<FoundLink> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let web = ["https://", "http://"].into_iter().find(|scheme| starts_with(line, at, scheme));
        if let Some(scheme) = web {
            let end = url_end(line, at);
            if end > at + scheme.len() {
                if cursor.is_none_or(|c| (at..end).contains(&c)) {
                    found.push(FoundLink { span: at..end, what: LinkText::Url(text(line, at..end)) });
                }
                at = end;
                continue;
            }
        } else if starts_with(line, at, "file://") {
            let len = line[at..]
                .iter()
                .take_while(|c| !c.is_whitespace() && !"\"'`<>()".contains(**c))
                .count();
            let end = trim_sentence(line, at, at + len);
            if cursor.is_none_or(|c| (at..end).contains(&c))
                && let Some(file) = parse_markdown_file_link(&text(line, at..end))
            {
                found.push(FoundLink { span: at..end, what: LinkText::File { file, sure: true } });
                at = end;
                continue;
            }
            if end > at {
                at = end;
                continue;
            }
        }
        at += 1;
    }
    found
}

/// How much of a path one character of it is, starting at `at`: more than one for the folders of
/// routes, such as `[id]` and `(home)`. `a.ts[4]` and `a.ts(3,7)` have none.
fn path_part(line: &[char], at: usize) -> usize {
    let Some(&c) = line.get(at) else { return 0 };
    if is_first(c) || matches!(c, '#' | '=' | '%') {
        return 1;
    }
    let name = |from: usize| {
        line[from..].iter().take_while(|c| is_word(**c) || matches!(c, '.' | '-')).count()
    };
    let run = |from: usize, bracket: char| {
        line[from..].iter().take(2).take_while(|c| **c == bracket).count()
    };
    match c {
        '[' => {
            let open = run(at, '[');
            let len = name(at + open);
            let close = run(at + open + len, ']');
            let end = at + open + len + close;
            let goes_on = line.get(end).is_some_and(|c| {
                is_word(*c) || is_separator(*c) || matches!(c, '.' | '-')
            });
            if len > 0 && close > 0 && goes_on { end - at } else { 0 }
        }
        '(' => {
            let len = name(at + 1);
            let end = at + 1 + len;
            let folder = len > 0
                && line.get(end) == Some(&')')
                && line.get(end + 1).is_some_and(|c| is_separator(*c));
            if folder { end + 1 - at } else { 0 }
        }
        _ => 0,
    }
}

/// The line a path names after itself, and where that ends: `:3:7`, `(3,7)`, `, line 3`,
/// ` on line 3` or `: line 3`. The words of the last three are no part of the link.
fn line_after(line: &[char], end: usize) -> Option<(usize, usize)> {
    let number = |at: usize| {
        let slice = line.get(at..)?;
        let mut n: usize = 0;
        let mut digits = 0usize;
        for &c in slice {
            let Some(d) = c.to_digit(10) else {
                break;
            };
            n = n.checked_mul(10)?.checked_add(d as usize)?;
            digits += 1;
        }
        if digits == 0 {
            return None;
        }
        Some((n.max(1), at + digits))
    };
    let is = |at: usize, c: char| line.get(at) == Some(&c);
    if is(end, ':')
        && let Some((n, after)) = number(end + 1)
    {
        let column = is(after, ':').then(|| number(after + 1)).flatten();
        return Some((n, column.map_or(after, |(_, after)| after)));
    }
    if is(end, '(')
        && let Some((n, after)) = number(end + 1)
    {
        if is(after, ')') {
            return Some((n, after + 1));
        }
        if is(after, ',') || is(after, ':') {
            let (_, after) = number(after + 1 + usize::from(is(after + 1, ' ')))?;
            return is(after, ')').then_some((n, after + 1));
        }
        return None;
    }
    let mut at = end;
    at += usize::from(line.get(at).is_some_and(|c| "\"'`".contains(*c)));
    at += usize::from(line.get(at).is_some_and(|c| ",:".contains(*c)));
    if starts_with(line, at.min(line.len()), " on line ") {
        at += 3;
    }
    if !starts_with(line, at.min(line.len()), " line ") {
        return None;
    }
    let (n, after) = number(at + 6)?;
    line.get(after).is_none_or(|c| !is_word(*c)).then_some((n, end))
}

/// Whether its last part ends in something like `.rs`.
fn has_extension(path: &str) -> bool {
    let name = path.rsplit(is_separator).next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.starts_with(char::is_alphabetic) && extension.chars().all(is_word)
    })
}

fn has_extension_chars(path: &[char]) -> bool {
    let start = path.iter().rposition(|c| is_separator(*c)).map_or(0, |i| i + 1);
    let name = &path[start..];
    let Some(dot) = name.iter().rposition(|c| *c == '.') else {
        return false;
    };
    let ext = &name[dot + 1..];
    ext.first().is_some_and(|c| c.is_alphabetic()) && ext.iter().all(|c| is_word(*c))
}

fn file_if_matches(line: &[char], span: Range<usize>, cursor: Option<usize>) -> Option<FoundLink> {
    if let Some(c) = cursor
        && c < span.start
    {
        return None;
    }
    let at_line = line_after(line, span.end);
    let end = at_line.map_or(span.end, |(_, end)| end);
    if let Some(c) = cursor
        && c >= end
    {
        return None;
    }
    let path = text(line, span.clone());
    let has_folder = path.contains(is_separator);
    let rooted = ["/", "~/", "./", "../"].iter().any(|root| path.starts_with(root))
        || path.get(1..2) == Some(":");
    let sure = match at_line {
        Some(_) => has_folder || has_extension(&path),
        None => rooted || has_folder && has_extension(&path),
    };
    let path = match path.strip_prefix("./") {
        Some(rest) => rest.to_owned(),
        None => path,
    };
    let file = ParsedFileLink { path, start_line: at_line.map(|(n, _)| n), end_line: None };
    Some(FoundLink { span: span.start..end, what: LinkText::File { file, sure } })
}

/// Names in quotes, for the ones that hold what would end them otherwise.
fn quoted(line: &[char], cursor: Option<usize>) -> Vec<FoundLink> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let quote = line[at];
        let opens = matches!(quote, '"' | '\'' | '`') && (at == 0 || !is_word(line[at - 1]));
        let close = opens
            .then(|| line[at + 1..].iter().position(|c| *c == quote))
            .flatten()
            .map(|len| at + 1 + len)
            .filter(|close| line.get(close + 1).is_none_or(|c| !is_word(*c)));
        let Some(close) = close else {
            at += 1;
            continue;
        };
        let name = &line[at + 1..close];
        let is_path = name.iter().any(|c| is_separator(*c)) || has_extension_chars(name);
        let is_web = name.windows(3).any(|w| w == [':', '/', '/']);
        if is_path
            && !is_web
            && name.iter().any(|c| matches!(c, ' ' | ',' | '\''))
            && let Some(link) = file_if_matches(line, at + 1..close, cursor)
        {
            found.push(link);
        }
        at = close + 1;
    }
    found
}

fn paths(line: &[char], cursor: Option<usize>) -> Vec<FoundLink> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < line.len() {
        if let Some(c) = cursor
            && at > c
        {
            break;
        }
        let is_start = at == 0 || !is_first(line[at - 1]) && !is_separator(line[at - 1]);
        if !is_start {
            at += 1;
            continue;
        }
        let mut end = at;
        let drive = line[at].is_ascii_alphabetic()
            && line.get(at + 1) == Some(&':')
            && line.get(at + 2).is_some_and(|c| is_separator(*c));
        if drive {
            end = at + 2;
        } else if matches!(line[at], '(' | '[') {
            let folder = path_part(line, at);
            if line.get(at + folder).is_some_and(|c| is_separator(*c)) {
                end = at + folder;
            }
        } else {
            while line.get(end).is_some_and(|c| is_first(*c)) {
                end += 1;
            }
        }
        while line.get(end).is_some_and(|c| is_separator(*c)) && path_part(line, end + 1) > 0 {
            end += 1;
            while let part @ 1.. = path_part(line, end) {
                end += part;
            }
        }
        // `..` is a folder. After a name, dots end a sentence.
        let dots = line[at..end].iter().rev().take_while(|c| **c == '.').count();
        let before = line[at..end].len() - dots;
        if dots > 2 || before > 0 && !is_separator(line[at + before - 1]) {
            end -= dots;
        }
        if end > at {
            if let Some(link) = file_if_matches(line, at..end, cursor) {
                found.push(link);
            }
            at = end;
        } else {
            at += 1;
        }
    }
    found
}

fn find_links(line: &[char], cursor: Option<usize>) -> Vec<FoundLink> {
    let mut found = urls(line, cursor);
    let addresses: Vec<Range<usize>> = found.iter().map(|link| link.span.clone()).collect();
    let files = quoted(line, cursor).into_iter().chain(paths(line, cursor));
    found.extend(files.filter(|file| {
        !addresses.iter().any(|url| file.span.start < url.end && url.start < file.span.end)
    }));
    found
}

/// What on the line may be a link. Where two overlap, the first one that names a file is the link.
#[cfg(test)]
pub fn links_on(line: &[char]) -> Vec<FoundLink> {
    find_links(line, None)
}

/// Only the links covering character `cursor` on `line`, avoiding string allocations for every
/// other token on the line during terminal hover.
pub fn links_at(line: &[char], cursor: usize) -> Vec<FoundLink> {
    find_links(line, Some(cursor))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The links that need no file to exist, as `path:line`.
    fn sure(line: &str) -> Vec<String> {
        let line: Vec<char> = line.chars().collect();
        let read = |link: FoundLink| match link.what {
            LinkText::Url(url) => Some(url),
            LinkText::File { file, sure: true } => {
                Some(file.start_line.map_or(file.path.clone(), |n| format!("{}:{n}", file.path)))
            }
            LinkText::File { .. } => None,
        };
        links_on(&line).into_iter().filter_map(read).collect()
    }

    #[test]
    fn addresses_end_where_the_sentence_goes_on() {
        for (line, url) in [
            ("see https://example.com/foo(bar).", "https://example.com/foo(bar)"),
            ("(https://example.com)", "https://example.com"),
            ("**https://example.com**", "https://example.com"),
            ("[docs](https://example.com/a?b=1#c) more", "https://example.com/a?b=1#c"),
            ("on http://[::1]:3000/", "http://[::1]:3000/"),
            ("  Local:   http://localhost:5173/", "http://localhost:5173/"),
            ("https://example.com/a。次", "https://example.com/a"),
            ("'https://example.com/a, b.rs'", "https://example.com/a"),
        ] {
            assert_eq!(sure(line), [url], "{line}");
        }
    }

    #[test]
    fn paths_are_found_in_what_programs_print() {
        for (line, paths) in [
            ("modified:   src/config/url.zig", vec!["src/config/url.zig"]),
            ("Edit src/main.ts.", vec!["src/main.ts"]),
            ("Loading /usr/share/foo...", vec!["/usr/share/foo"]),
            ("cd ../..", vec!["../.."]),
            ("cat ~/.config/app `./b.txt`", vec!["~/.config/app", "b.txt"]),
            ("(@scope/pkg/src/a.ts, docs/b.md)", vec!["@scope/pkg/src/a.ts", "docs/b.md"]),
            ("src/app/(home)/[[...slug]]/page.tsx", vec!["src/app/(home)/[[...slug]]/page.tsx"]),
            ("routes/$id.tsx", vec!["routes/$id.tsx"]),
            ("[ERROR]src/a.ts --config=web/b.ts", vec!["src/a.ts", "web/b.ts"]),
            ("گزارش\u{200C}ها/界.md", vec!["گزارش\u{200C}ها/界.md"]),
            (r"C:\repo\a.ts:3", vec![r"C:\repo\a.ts:3"]),
            ("open 'my dir/a.txt'", vec!["my dir/a.txt", "dir/a.txt"]),
        ] {
            assert_eq!(sure(line), paths, "{line}");
        }
    }

    #[test]
    fn the_line_is_read_next_to_the_path() {
        for (line, found) in [
            ("src/a.ts:3:7 - error", "src/a.ts:3"),
            ("  --> src/app/mod.rs:88:5", "src/app/mod.rs:88"),
            ("src/a.ts:12:const x = 1", "src/a.ts:12"),
            ("src/a.ts:const x = 1", "src/a.ts"),
            ("src/a.ts(3,7): error", "src/a.ts:3"),
            ("a.ts:3:7: error", "a.ts:3"),
            ("a.cs(3,7): error", "a.cs:3"),
            ("    at main (/repo/a.js:2:9)", "/repo/a.js:2"),
            ("    at file:///repo/a%20b.mjs:2:9", "/repo/a b.mjs:2"),
            ("  File \"main.py\", line 12, in f", "main.py:12"),
            ("./run.sh: line 3: foo", "run.sh:3"),
            ("run.sh: line 3: foo", "run.sh:3"),
            ("in /srv/index.php on line 4", "/srv/index.php:4"),
        ] {
            assert_eq!(sure(line), [found], "{line}");
        }
        let line: Vec<char> = "src/a.ts:3:7 bad".chars().collect();
        assert_eq!(links_on(&line)[0].span, 0..12, "the numbers are part of what is pressed");
    }

    #[test]
    fn words_are_only_links_if_there_is_such_a_file() {
        for line in ["// a comment", "s3://bucket/key.txt", "Node.js is fast", "at 12:30:45", "README",
                     "origin/main and/or", "", "...", "a.ts[4]"] {
            assert!(sure(line).is_empty(), "{line}: {:?}", sure(line));
        }
        let line: Vec<char> = "?? Cargo.toml".chars().collect();
        assert!(links_on(&line).iter().any(|link| matches!(
            &link.what,
            LinkText::File { file, sure: false } if file.path == "Cargo.toml"
        )));
    }

    #[test]
    fn links_at_matches_links_on_for_every_cursor_position() {
        for raw in [
            "see https://example.com/a and src/app/mod.rs:42:5 plus `./foo.txt`",
            "  File \"main.py\", line 12, in f -> http://localhost:3000/test",
            "plain text without any links at all",
        ] {
            let chars: Vec<char> = raw.chars().collect();
            let all = links_on(&chars);
            for cursor in 0..=chars.len() {
                let expected: Vec<FoundLink> = all
                    .iter()
                    .filter(|l| l.span.contains(&cursor))
                    .cloned()
                    .collect();
                assert_eq!(
                    links_at(&chars, cursor),
                    expected,
                    "mismatch at cursor {cursor} on {raw:?}"
                );
            }
        }
    }
}
