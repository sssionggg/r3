#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use url::Url;

pub const ASSISTANT_CITATION_HREF_PREFIX: &str = "t3-citation://v1/";
pub const ASSISTANT_CITATION_MAX_TEXT_LENGTH: usize = 8_000;
pub const ASSISTANT_CITATION_MAX_COMMENT_LENGTH: usize = 8_000;
pub const ASSISTANT_CITATION_CONTEXT_LENGTH: usize = 32;
pub const ASSISTANT_CITATION_MAX_ID_LENGTH: usize = 4_096;
pub const MAX_CITATION_HREF_LENGTH: usize = 9
    * (ASSISTANT_CITATION_MAX_TEXT_LENGTH
        + ASSISTANT_CITATION_MAX_COMMENT_LENGTH
        + 3 * ASSISTANT_CITATION_MAX_ID_LENGTH
        + 2 * ASSISTANT_CITATION_CONTEXT_LENGTH)
    + 1_000;

/// Structured citation referencing an excerpt of an assistant message, wire-compatible with
/// T3 Code's `packages/shared/src/assistantCitations.ts` (`t3-citation://v1/...`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct AssistantCitation {
    pub environment_id: String,
    pub thread_id: String,
    pub message_id: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub prefix: String,
    pub suffix: String,
    pub comment: Option<String>,
}

impl AssistantCitation {
    pub fn with_comment(&self, comment: &str) -> Self {
        let mut next = self.clone();
        let trimmed = comment.trim();
        next.comment = (!trimmed.is_empty()).then(|| truncate_utf16(trimmed, ASSISTANT_CITATION_MAX_COMMENT_LENGTH));
        next
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserMessageSegment {
    Text(String),
    Citation(Box<AssistantCitation>),
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn format_assistant_citation_href(citation: &AssistantCitation) -> String {
    let path = format!(
        "{}/{}/{}",
        super::format::percent_encode_path_segment(&citation.environment_id),
        super::format::percent_encode_path_segment(&citation.thread_id),
        super::format::percent_encode_path_segment(&citation.message_id),
    );
    let start_str = citation.start.to_string();
    let end_str = citation.end.to_string();
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("text", &citation.text);
    ser.append_pair("start", &start_str);
    ser.append_pair("end", &end_str);
    ser.append_pair("prefix", &citation.prefix);
    ser.append_pair("suffix", &citation.suffix);
    if let Some(comment) = citation.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        ser.append_pair("comment", comment);
    }
    let query = ser.finish();
    format!("{ASSISTANT_CITATION_HREF_PREFIX}{path}?{query}")
}

pub fn serialize_assistant_citation(citation: &AssistantCitation) -> String {
    format!("[Assistant quote]({})", format_assistant_citation_href(citation))
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn truncate_utf16(s: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end_byte = idx + ch.len_utf8();
    }
    s[..end_byte].to_owned()
}

fn suffix_utf16(s: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut start_byte = s.len();
    for (idx, ch) in s.char_indices().rev() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        start_byte = idx;
    }
    s[start_byte..].to_owned()
}

pub fn parse_assistant_citation_href(href: &str) -> Option<AssistantCitation> {
    if !href.starts_with(ASSISTANT_CITATION_HREF_PREFIX) || href.len() > MAX_CITATION_HREF_LENGTH {
        return None;
    }
    let parsed = Url::parse(href).ok()?;
    if parsed.scheme() != "t3-citation"
        || parsed.host_str() != Some("v1")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }

    // Preserve raw path segments before URL dot-segment canonicalization (`.` / `..` are valid IDs).
    let rest = &href[ASSISTANT_CITATION_HREF_PREFIX.len()..];
    let raw_path = rest.split_once('?')?.0;
    let mut parts = raw_path.split('/');
    let env_raw = parts.next()?;
    let thread_raw = parts.next()?;
    let msg_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let environment_id = percent_decode_strict(env_raw)?;
    let thread_id = percent_decode_strict(thread_raw)?;
    let message_id = percent_decode_strict(msg_raw)?;

    if environment_id.is_empty()
        || thread_id.is_empty()
        || message_id.is_empty()
        || utf16_len(&environment_id) > ASSISTANT_CITATION_MAX_ID_LENGTH
        || utf16_len(&thread_id) > ASSISTANT_CITATION_MAX_ID_LENGTH
        || utf16_len(&message_id) > ASSISTANT_CITATION_MAX_ID_LENGTH
    {
        return None;
    }

    let mut text: Option<String> = None;
    let mut start_raw: Option<String> = None;
    let mut end_raw: Option<String> = None;
    let mut prefix: Option<String> = None;
    let mut suffix: Option<String> = None;
    let mut comment: Option<String> = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "text" if text.is_none() => text = Some(v.into_owned()),
            "start" if start_raw.is_none() => start_raw = Some(v.into_owned()),
            "end" if end_raw.is_none() => end_raw = Some(v.into_owned()),
            "prefix" if prefix.is_none() => prefix = Some(v.into_owned()),
            "suffix" if suffix.is_none() => suffix = Some(v.into_owned()),
            "comment" if comment.is_none() => comment = Some(v.into_owned()),
            _ => return None,
        }
    }

    let text = text?;
    let start_raw = start_raw?;
    let end_raw = end_raw?;
    let prefix = prefix?;
    let suffix = suffix?;

    if start_raw.is_empty()
        || start_raw.len() > 16
        || !start_raw.bytes().all(|b| b.is_ascii_digit())
        || end_raw.is_empty()
        || end_raw.len() > 16
        || !end_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let start: usize = start_raw.parse().ok()?;
    let end: usize = end_raw.parse().ok()?;
    if end < start {
        return None;
    }

    if text.trim().is_empty()
        || utf16_len(&text) > ASSISTANT_CITATION_MAX_TEXT_LENGTH
        || utf16_len(&prefix) > ASSISTANT_CITATION_CONTEXT_LENGTH
        || utf16_len(&suffix) > ASSISTANT_CITATION_CONTEXT_LENGTH
    {
        return None;
    }

    let comment = match comment {
        Some(raw) => {
            if utf16_len(&raw) > ASSISTANT_CITATION_MAX_COMMENT_LENGTH {
                return None;
            }
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        None => None,
    };

    Some(AssistantCitation {
        environment_id,
        thread_id,
        message_id,
        text,
        start,
        end,
        prefix,
        suffix,
        comment,
    })
}

pub fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

pub fn assistant_citation_label(citation: &AssistantCitation) -> String {
    let source = citation
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or(&citation.text);
    let preview = super::format::collapse_single_line(source);
    if utf16_len(&preview) <= 64 {
        return preview;
    }
    format!("{}…", truncate_utf16(&preview, 64))
}

const CITATION_LINK_MARKER: &str = "[Assistant quote](t3-citation://v1/";
const CITATION_LINK_PREFIX_LEN: usize = "[Assistant quote](".len();

/// Finds the next valid `[Assistant quote](t3-citation://v1/...)` link in `raw` starting at
/// `from`, returning `(match_start, match_end, citation)`.
fn find_next_citation(raw: &str, mut from: usize) -> Option<(usize, usize, AssistantCitation)> {
    let bytes = raw.as_bytes();
    while from < raw.len() {
        let rel = raw[from..].find(CITATION_LINK_MARKER)?;
        let match_start = from + rel;
        let href_start = match_start + CITATION_LINK_PREFIX_LEN;
        let mut scan = href_start;
        let mut close_idx = None;
        while scan < bytes.len() {
            let b = bytes[scan];
            if b == b')' {
                close_idx = Some(scan);
                break;
            }
            if b.is_ascii_whitespace() {
                break;
            }
            scan += 1;
        }
        if let Some(close) = close_idx
            && let Some(citation) = parse_assistant_citation_href(&raw[href_start..close])
        {
            return Some((match_start, close + 1, citation));
        }
        from = href_start;
    }
    None
}

/// Splits a user message into plain/markdown text segments and parsed `AssistantCitation` embeds.
pub fn split_message_with_citations(raw: &str) -> Vec<UserMessageSegment> {
    if !raw.contains(CITATION_LINK_MARKER) {
        return if raw.is_empty() {
            Vec::new()
        } else {
            vec![UserMessageSegment::Text(raw.to_owned())]
        };
    }

    let mut segments = Vec::new();
    let mut cursor = 0usize;
    let mut found_any = false;

    while let Some((match_start, match_end, citation)) = find_next_citation(raw, cursor) {
        let before = &raw[cursor..match_start];
        let trimmed_before = if found_any {
            before.trim_matches(['\n', '\r'])
        } else {
            before.trim_end_matches(['\n', '\r'])
        };
        if !trimmed_before.trim().is_empty() {
            segments.push(UserMessageSegment::Text(trimmed_before.to_owned()));
        }
        segments.push(UserMessageSegment::Citation(Box::new(citation)));
        found_any = true;
        cursor = match_end;
    }

    if !found_any {
        return vec![UserMessageSegment::Text(raw.to_owned())];
    }

    let tail = raw[cursor..].trim_start_matches(['\n', '\r']);
    if !tail.trim().is_empty() {
        segments.push(UserMessageSegment::Text(tail.to_owned()));
    }
    segments
}

/// Replaces inline `t3-citation://v1/...` markdown links with readable plain text for Copy & Find.
pub fn assistant_citations_to_plain_text(prompt: &str) -> String {
    if !prompt.contains(CITATION_LINK_MARKER) {
        return prompt.to_owned();
    }
    let mut out = String::with_capacity(prompt.len());
    let mut cursor = 0usize;
    while let Some((match_start, match_end, cit)) = find_next_citation(prompt, cursor) {
        out.push_str(&prompt[cursor..match_start]);
        out.push_str(&cit.text);
        if let Some(comment) = cit.comment.as_deref() {
            out.push_str("\nComment: ");
            out.push_str(comment);
        }
        cursor = match_end;
    }
    out.push_str(&prompt[cursor..]);
    out
}

/// Lightly strips inline Markdown punctuation so a passage selected from rendered prose can still
/// locate its surrounding `prefix`/`suffix` and offsets against the raw assistant Markdown source.
fn strip_markdown_for_citation_context(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    for (line_idx, raw_line) in md.lines().enumerate() {
        if line_idx > 0 {
            out.push(' ');
        }
        let mut line = raw_line.trim_start();
        // Strip blockquote prefixes (`> `).
        while let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        }
        // Strip heading markers (`### `).
        if line.starts_with('#') {
            let hashes = line.bytes().take_while(|&b| b == b'#').count();
            if hashes <= 6 && line.as_bytes().get(hashes) == Some(&b' ') {
                line = line[hashes + 1..].trim_start();
            }
        }
        // Strip unordered / ordered list bullets.
        if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
        {
            line = rest.trim_start();
        } else {
            let digits = line.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0
                && digits <= 4
                && matches!(line.as_bytes().get(digits), Some(b'.' | b')'))
                && line.as_bytes().get(digits + 1) == Some(&b' ')
            {
                line = line[digits + 2..].trim_start();
            }
        }

        // Strip `[label](url)` -> `label`, inline ticks, and emphasis markers.
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'['
                && let Some(close_br) = line[i + 1..].find(']')
            {
                let label_end = i + 1 + close_br;
                if bytes.get(label_end + 1) == Some(&b'(')
                    && let Some(close_par) = line[label_end + 2..].find(')')
                {
                    out.push_str(&line[i + 1..label_end]);
                    i = label_end + 2 + close_par + 1;
                    continue;
                }
            }
            if bytes[i] == b'`' {
                i += 1;
                continue;
            }
            if i + 1 < bytes.len()
                && ((bytes[i] == b'*' && bytes[i + 1] == b'*')
                    || (bytes[i] == b'_' && bytes[i + 1] == b'_')
                    || (bytes[i] == b'~' && bytes[i + 1] == b'~'))
            {
                i += 2;
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Builds an `AssistantCitation` with normalized `start`/`end` UTF-16 offsets and 32-unit
/// `prefix`/`suffix` context windows from the assistant message source and selected text.
pub fn create_assistant_citation(
    environment_id: &str,
    thread_id: &str,
    message_id: &str,
    source_body: &str,
    selected_text: &str,
) -> Option<AssistantCitation> {
    let trimmed = selected_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let env_id = if environment_id.trim().is_empty() {
        "local"
    } else {
        environment_id.trim()
    };
    let text = truncate_utf16(trimmed, ASSISTANT_CITATION_MAX_TEXT_LENGTH);
    let quote_norm = collapse_whitespace(&text);

    let locate = |haystack: &str| -> Option<(usize, usize, String, String)> {
        let norm = collapse_whitespace(haystack);
        let byte_start = norm.find(&quote_norm)?;
        let byte_end = byte_start + quote_norm.len();
        let before = &norm[..byte_start];
        let after = &norm[byte_end..];
        let start = utf16_len(before);
        let end = start + utf16_len(&quote_norm);
        let prefix = suffix_utf16(before, ASSISTANT_CITATION_CONTEXT_LENGTH);
        let suffix = truncate_utf16(after, ASSISTANT_CITATION_CONTEXT_LENGTH);
        Some((start, end, prefix, suffix))
    };

    let (start, end, prefix, suffix) = locate(source_body)
        .or_else(|| locate(&strip_markdown_for_citation_context(source_body)))
        .unwrap_or_else(|| (0, utf16_len(&quote_norm), String::new(), String::new()));

    Some(AssistantCitation {
        environment_id: truncate_utf16(env_id, ASSISTANT_CITATION_MAX_ID_LENGTH),
        thread_id: truncate_utf16(thread_id, ASSISTANT_CITATION_MAX_ID_LENGTH),
        message_id: truncate_utf16(message_id, ASSISTANT_CITATION_MAX_ID_LENGTH),
        text,
        start,
        end,
        prefix,
        suffix,
        comment: None,
    })
}

pub const THREAD_LINK_V1_PREFIX: &str = "t3-thread://v1/";
pub const THREAD_LINK_V2_PREFIX: &str = "t3-thread://v2/";
pub const DEFAULT_HOSTED_APP_URL: &str = "https://app.t3.codes";

const NON_THREAD_APP_SEGMENTS: &[&str] = &[
    "api",
    "assets",
    "attachments",
    "draft",
    "mcp",
    "oauth",
    "projects",
    "settings",
];

/// Parsed T3 Code thread link matching Electron's `packages/shared/src/threadLinks.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedThreadLink {
    pub environment_id: Option<String>,
    pub thread_id: String,
    pub hosted: bool,
}

impl ParsedThreadLink {
    /// Candidate thread IDs in priority order: as-written first, then percent-decoded for
    /// custom-scheme (`t3-thread://`) links (matching Electron's `threadLinkCandidates`).
    pub fn candidates(&self) -> Vec<String> {
        let mut out = vec![self.thread_id.clone()];
        if !self.hosted
            && let Some(decoded) = percent_decode_strict(&self.thread_id)
            && !decoded.trim().is_empty()
            && decoded != self.thread_id
        {
            out.push(decoded);
        }
        out
    }
}

fn valid_thread_link_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && trimmed == raw && !raw.chars().any(char::is_control)
}

fn parse_hosted_thread_path(path: &str) -> Option<ParsedThreadLink> {
    let (env_seg, rest) = path.split_once('/')?;
    if env_seg.is_empty() || rest.is_empty() || rest.contains('/') {
        return None;
    }
    let env_id = percent_decode_strict(env_seg)?;
    let thread_id = percent_decode_strict(rest)?;
    if !valid_thread_link_id(&env_id) || !valid_thread_link_id(&thread_id) {
        return None;
    }
    Some(ParsedThreadLink {
        environment_id: Some(env_id),
        thread_id,
        hosted: true,
    })
}

fn url_origin_key(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    match parsed.port() {
        Some(p) => Some(format!("{scheme}://{host}:{p}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

/// Parses `t3-thread://v1/{threadId}`, `t3-thread://v2/{envId}/{threadId}`,
/// `https://app.t3.codes/threads/{env}/{thread}`, and matching app-origin thread routes.
pub fn parse_thread_link_href(href: &str, app_origins: &[String]) -> Option<ParsedThreadLink> {
    let trimmed = href.trim();
    if let Some(rest) = trimmed.strip_prefix(THREAD_LINK_V1_PREFIX) {
        if !valid_thread_link_id(rest) || rest.chars().any(char::is_whitespace) {
            return None;
        }
        return Some(ParsedThreadLink {
            environment_id: None,
            thread_id: rest.to_owned(),
            hosted: false,
        });
    }
    if let Some(rest) = trimmed.strip_prefix(THREAD_LINK_V2_PREFIX) {
        let (env_id, thread_id) = rest.split_once('/')?;
        if !valid_thread_link_id(env_id)
            || !valid_thread_link_id(thread_id)
            || env_id.chars().any(char::is_whitespace)
            || thread_id.chars().any(char::is_whitespace)
        {
            return None;
        }
        return Some(ParsedThreadLink {
            environment_id: Some(env_id.to_owned()),
            thread_id: thread_id.to_owned(),
            hosted: false,
        });
    }
    let hosted_prefix = format!("{DEFAULT_HOSTED_APP_URL}/threads/");
    if let Some(rest) = trimmed.strip_prefix(&hosted_prefix) {
        if rest.contains('?') || rest.contains('#') {
            return None;
        }
        return parse_hosted_thread_path(rest);
    }
    if !app_origins.is_empty()
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
    {
        let parsed = Url::parse(trimmed).ok()?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return None;
        }
        let target_origin = url_origin_key(trimmed)?;
        if !app_origins
            .iter()
            .filter_map(|o| url_origin_key(o))
            .any(|o| o == target_origin)
        {
            return None;
        }
        let path = parsed.path();
        if let Some(rest) = path.strip_prefix("/threads/") {
            return parse_hosted_thread_path(rest);
        }
        let trimmed_path = path.trim_start_matches('/');
        let first_seg = trimmed_path.split_once('/')?.0;
        if NON_THREAD_APP_SEGMENTS.contains(&first_seg) {
            return None;
        }
        return parse_hosted_thread_path(trimmed_path);
    }
    None
}

/// Rewrites bare `<t3-thread://...>` autolinks outside inline code spans into labeled Markdown
/// links `[Title](t3-thread://...)` using `resolve_label`, matching Electron's `MarkdownThreadLink`.
pub fn relabel_thread_autolinks(
    prose: &str,
    mut resolve_label: impl FnMut(&ParsedThreadLink) -> Option<String>,
) -> String {
    if !prose.contains("<t3-thread://") {
        return prose.to_owned();
    }
    let bytes = prose.as_bytes();
    let mut out = String::with_capacity(prose.len() + 32);
    let mut i = 0usize;
    let mut in_code_ticks: usize = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let run = i - start;
            if in_code_ticks == 0 {
                in_code_ticks = run;
            } else if in_code_ticks == run {
                in_code_ticks = 0;
            }
            out.push_str(&prose[start..i]);
            continue;
        }
        if in_code_ticks == 0 && prose[i..].starts_with("<t3-thread://") {
            let rest = &prose[i + 1..];
            if let Some(end_rel) = rest.find(|c: char| c == '>' || c.is_whitespace())
                && rest.as_bytes()[end_rel] == b'>'
            {
                let href = &rest[..end_rel];
                if let Some(parsed) = parse_thread_link_href(href, &[])
                    && let Some(raw_label) = resolve_label(&parsed)
                {
                    let clean = raw_label
                        .replace('\n', " ")
                        .replace('[', "\\[")
                        .replace(']', "\\]");
                    let clean = clean.trim();
                    if !clean.is_empty() {
                        out.push('[');
                        out.push_str(clean);
                        out.push_str("](");
                        out.push_str(href);
                        out.push(')');
                        i += 1 + end_rel + 1;
                        continue;
                    }
                }
            }
        }
        let ch = prose[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
