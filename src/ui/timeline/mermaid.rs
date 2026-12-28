#![forbid(unsafe_code)]

//! Native GPU Mermaid diagram parser, layered layout engine, and Rune vector renderer.
//! Supports `flowchart`/`graph` (TD/TB/LR/RL/BT, shapes, edge labels, subgraphs),
//! `sequenceDiagram` (participants, actors, messages, self-loops, notes), and
//! `stateDiagram` / `stateDiagram-v2` (start/end dots, states, labeled transitions).

use std::collections::{HashMap, HashSet, VecDeque};

use rune::{Color, El, LineCap, Shape, canvas_with, el, text};
use rune_kit::Kit;

use crate::ui::theme::{is_dark, meta_font};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    TopDown,
    BottomTop,
    LeftRight,
    RightLeft,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeShape {
    Rect,
    Rounded,
    Stadium,
    Circle,
    Diamond,
    Subroutine,
    StartEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EdgeStyle {
    Solid,
    Dotted,
    Thick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowNode {
    pub id: String,
    pub label: String,
    pub shape: NodeShape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub style: EdgeStyle,
    pub arrow_end: bool,
    pub arrow_start: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowSubgraph {
    pub title: String,
    pub nodes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowGraph {
    pub direction: Direction,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub subgraphs: Vec<FlowSubgraph>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeqParticipant {
    pub id: String,
    pub label: String,
    pub is_actor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeqArrowKind {
    SolidArrow,
    DottedArrow,
    SolidLine,
    DottedLine,
    SolidCross,
    DottedCross,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SeqItem {
    Message {
        from: String,
        to: String,
        label: String,
        kind: SeqArrowKind,
    },
    Note {
        participants: Vec<String>,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SequenceDiagram {
    pub participants: Vec<SeqParticipant>,
    pub items: Vec<SeqItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MermaidDiagram {
    Flowchart(FlowGraph),
    Sequence(SequenceDiagram),
    State(FlowGraph),
}

const MAX_MERMAID_INPUT_BYTES: usize = 16_384;
const MAX_FLOW_NODES: usize = 80;
const MAX_FLOW_EDGES: usize = 200;
const MAX_FLOW_SUBGRAPHS: usize = 20;
const MAX_SEQ_PARTICIPANTS: usize = 24;
const MAX_SEQ_ITEMS: usize = 120;
const MAX_LABEL_CHARS: usize = 240;

/// Parses a fenced `mermaid` code block into a renderable diagram, or `None` for unsupported
/// diagram types or empty/invalid input (in which case callers fall back to raw source).
pub(crate) fn parse_mermaid(src: &str) -> Option<MermaidDiagram> {
    if src.len() > MAX_MERMAID_INPUT_BYTES {
        return None;
    }
    let lines: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();
    let header = *lines.first()?;
    let lower = header.to_ascii_lowercase();
    if lower.starts_with("flowchart") || lower.starts_with("graph") {
        let dir = parse_direction(header);
        let graph = parse_flowchart(&lines[1..], dir)?;
        Some(MermaidDiagram::Flowchart(graph))
    } else if lower.starts_with("sequencediagram") {
        let seq = parse_sequence(&lines[1..])?;
        Some(MermaidDiagram::Sequence(seq))
    } else if lower.starts_with("statediagram") {
        let graph = parse_state_diagram(&lines[1..])?;
        Some(MermaidDiagram::State(graph))
    } else {
        None
    }
}

fn parse_direction(header: &str) -> Direction {
    let token = header
        .split_whitespace()
        .nth(1)
        .unwrap_or("TD")
        .trim_end_matches(';')
        .to_ascii_uppercase();
    match token.as_str() {
        "LR" => Direction::LeftRight,
        "RL" => Direction::RightLeft,
        "BT" => Direction::BottomTop,
        _ => Direction::TopDown,
    }
}

fn clean_label(raw: &str) -> String {
    let mut s = raw.trim().to_owned();
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s = s[1..s.len() - 1].to_owned();
    }
    let cleaned = s
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > MAX_LABEL_CHARS {
        let mut out: String = trimmed.chars().take(MAX_LABEL_CHARS.saturating_sub(1)).collect();
        out.push('…');
        out
    } else {
        trimmed.to_owned()
    }
}

/// Splits `s` on `sep` only when outside double quotes and `[...]`/`(...)`/`{...}` nesting.
/// When `preserve_html_entities` is true and `sep == ';'`, avoids splitting `&amp;`, `&lt;`, etc.
fn split_outside_delimiters(s: &str, sep: char, preserve_html_entities: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_quote = false;
    let mut bracket_depth: i32 = 0;
    let mut paren_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    for (i, ch) in s.char_indices() {
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        match ch {
            '[' => {
                bracket_depth += 1;
                continue;
            }
            ']' => {
                bracket_depth = (bracket_depth - 1).max(0);
                continue;
            }
            '(' => {
                paren_depth += 1;
                continue;
            }
            ')' => {
                paren_depth = (paren_depth - 1).max(0);
                continue;
            }
            '{' => {
                brace_depth += 1;
                continue;
            }
            '}' => {
                brace_depth = (brace_depth - 1).max(0);
                continue;
            }
            _ => {}
        }
        if ch == sep && bracket_depth == 0 && paren_depth == 0 && brace_depth == 0 {
            if preserve_html_entities && sep == ';' {
                let prefix = &s[start..i];
                if let Some(amp_idx) = prefix.rfind('&') {
                    let entity = &prefix[amp_idx + 1..];
                    if !entity.is_empty()
                        && entity.len() <= 10
                        && entity.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'#')
                    {
                        continue;
                    }
                }
            }
            out.push(&s[start..i]);
            start = i + ch.len_utf8();
        }
    }
    out.push(&s[start..]);
    out
}

fn upsert_node(
    nodes: &mut Vec<FlowNode>,
    index: &mut HashMap<String, usize>,
    id: &str,
    label: Option<String>,
    shape: Option<NodeShape>,
    active_subgraphs: &mut [FlowSubgraph],
) -> bool {
    let id = id.trim();
    if id.is_empty() {
        return true;
    }
    if let Some(&idx) = index.get(id) {
        if let Some(lbl) = label
            && !lbl.is_empty()
        {
            nodes[idx].label = lbl;
        }
        if let Some(sh) = shape {
            nodes[idx].shape = sh;
        }
    } else {
        if nodes.len() >= MAX_FLOW_NODES {
            return false;
        }
        let idx = nodes.len();
        index.insert(id.to_owned(), idx);
        nodes.push(FlowNode {
            id: id.to_owned(),
            label: label.filter(|l| !l.is_empty()).unwrap_or_else(|| id.to_owned()),
            shape: shape.unwrap_or(NodeShape::Rect),
        });
    }
    for sg in active_subgraphs.iter_mut() {
        if !sg.nodes.iter().any(|n| n == id) {
            sg.nodes.push(id.to_owned());
        }
    }
    true
}

/// Strips a trailing Mermaid class shorthand (`:::className`) outside quotes/brackets.
fn strip_class_suffix(s: &str) -> &str {
    let mut in_quote = false;
    let mut bracket_depth: i32 = 0;
    let mut paren_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut last_class_at: Option<usize> = None;

    for (i, ch) in s.char_indices() {
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        match ch {
            '[' => bracket_depth += 1,
            ']' => bracket_depth = (bracket_depth - 1).max(0),
            '(' => paren_depth += 1,
            ')' => paren_depth = (paren_depth - 1).max(0),
            '{' => brace_depth += 1,
            '}' => brace_depth = (brace_depth - 1).max(0),
            ':' if bracket_depth == 0
                && paren_depth == 0
                && brace_depth == 0
                && s[i..].starts_with(":::") =>
            {
                let suffix = &s[i + 3..];
                if !suffix.is_empty()
                    && suffix
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
                {
                    last_class_at = Some(i);
                }
            }
            _ => {}
        }
    }
    match last_class_at {
        Some(idx) => s[..idx].trim_end(),
        None => s,
    }
}

/// Parses one node token like `A[Start]`, `B{"Check?"}`, `C((Done))`, `D([Pill])`, `A[Hi]:::hot`,
/// or bare `A` / `开始`.
fn parse_node_token(raw: &str) -> Option<(String, Option<String>, Option<NodeShape>)> {
    let s = strip_class_suffix(raw.trim().trim_end_matches(';').trim());
    if s.is_empty() {
        return None;
    }
    // Find first shape opener `[`, `(`, `{`.
    let opener_pos = s.find(['[', '(', '{']);
    let Some(pos) = opener_pos else {
        if s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Some((s.to_owned(), None, None));
        }
        return None;
    };
    let id = s[..pos].trim();
    if id.is_empty() || id.contains(char::is_whitespace) {
        return None;
    }
    let rest = s[pos..].trim();
    let (inner, shape) = if let Some(inner) = rest.strip_prefix("([").and_then(|r| r.strip_suffix("])")) {
        (inner, NodeShape::Stadium)
    } else if let Some(inner) = rest.strip_prefix("[[").and_then(|r| r.strip_suffix("]]")) {
        (inner, NodeShape::Subroutine)
    } else if let Some(inner) = rest.strip_prefix("((").and_then(|r| r.strip_suffix("))")) {
        (inner, NodeShape::Circle)
    } else if let Some(inner) = rest.strip_prefix("[(").and_then(|r| r.strip_suffix(")]")) {
        (inner, NodeShape::Stadium)
    } else if let Some(inner) = rest.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
        (inner, NodeShape::Diamond)
    } else if let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        (inner, NodeShape::Rect)
    } else if let Some(inner) = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        (inner, NodeShape::Rounded)
    } else {
        let inner = rest.strip_prefix('{').and_then(|r| r.strip_suffix('}'))?;
        (inner, NodeShape::Diamond)
    };
    Some((id.to_owned(), Some(clean_label(inner)), Some(shape)))
}

struct EdgeMatch {
    start: usize,
    end: usize,
    label: Option<String>,
    style: EdgeStyle,
    arrow_start: bool,
    arrow_end: bool,
}

/// Matches a simple or extended flowchart connector at the start of `rest`, returning
/// `(token_len, style, arrow_start, arrow_end)`.
fn match_simple_connector(rest: &str) -> Option<(usize, EdgeStyle, bool, bool)> {
    let bytes = rest.as_bytes();
    // Dotted connectors: `<-.->`, `<-..->`, `-.->`, `-..->`, `-.-`, `-..-`
    if rest.starts_with("<-") {
        let mut j = 2;
        let mut dots = 0;
        while j < bytes.len() && bytes[j] == b'.' {
            dots += 1;
            j += 1;
        }
        if dots >= 1 && rest[j..].starts_with("->") {
            return Some((j + 2, EdgeStyle::Dotted, true, true));
        }
    }
    if rest.starts_with("-.") {
        let mut j = 1;
        while j < bytes.len() && bytes[j] == b'.' {
            j += 1;
        }
        if rest[j..].starts_with("->") {
            return Some((j + 2, EdgeStyle::Dotted, false, true));
        }
        if rest[j..].starts_with('-') {
            return Some((j + 1, EdgeStyle::Dotted, false, false));
        }
    }
    // Thick connectors: `<===>`, `<==>`, `===>`, `==>`, `====`, `===`
    if rest.starts_with("<==") {
        let mut j = 1;
        while j < bytes.len() && bytes[j] == b'=' {
            j += 1;
        }
        if j >= 3 && rest[j..].starts_with('>') {
            return Some((j + 1, EdgeStyle::Thick, true, true));
        }
    }
    if rest.starts_with("==") {
        let mut j = 0;
        while j < bytes.len() && bytes[j] == b'=' {
            j += 1;
        }
        if rest[j..].starts_with('>') {
            return Some((j + 1, EdgeStyle::Thick, false, true));
        }
        if j >= 3 {
            return Some((j, EdgeStyle::Thick, false, false));
        }
    }
    // Solid connectors with optional `<`/`o`/`x` start and `>`/`o`/`x` end:
    // `<-->`, `<--->`, `o--o`, `x--x`, `-->`, `--->`, `--o`, `--x`, `---`, `----`
    if let Some(&first) = bytes.first() {
        let (start_off, has_start_cap) = match first {
            b'<' | b'o' | b'x' if bytes.get(1) == Some(&b'-') && bytes.get(2) == Some(&b'-') => {
                (1, true)
            }
            b'-' if bytes.get(1) == Some(&b'-') => (0, false),
            _ => return None,
        };
        let mut j = start_off;
        while j < bytes.len() && bytes[j] == b'-' {
            j += 1;
        }
        let dash_count = j - start_off;
        if dash_count >= 2 {
            if let Some(&end_b) = bytes.get(j) {
                match end_b {
                    b'>' | b'o' | b'x' => {
                        let arrow_end = end_b == b'>';
                        let arrow_start = first == b'<';
                        return Some((j + 1, EdgeStyle::Solid, arrow_start, arrow_end));
                    }
                    _ => {}
                }
            }
            if !has_start_cap && dash_count >= 3 {
                return Some((j, EdgeStyle::Solid, false, false));
            }
        }
    }
    None
}

/// Finds the first Mermaid flowchart connector outside brackets/quotes in `line`.
fn find_next_connector(line: &str) -> Option<EdgeMatch> {
    let mut bracket_depth: i32 = 0;
    let mut paren_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_quote = false;

    for (i, ch) in line.char_indices() {
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        match ch {
            '[' => {
                bracket_depth += 1;
                continue;
            }
            ']' => {
                bracket_depth = (bracket_depth - 1).max(0);
                continue;
            }
            '(' => {
                paren_depth += 1;
                continue;
            }
            ')' => {
                paren_depth = (paren_depth - 1).max(0);
                continue;
            }
            '{' => {
                brace_depth += 1;
                continue;
            }
            '}' => {
                brace_depth = (brace_depth - 1).max(0);
                continue;
            }
            _ => {}
        }
        if bracket_depth > 0 || paren_depth > 0 || brace_depth > 0 {
            continue;
        }

        let rest = &line[i..];

        // Check inline-labeled forms: `-- text -->`, `-. text .->`, `== text ==>`
        if let Some(after) = rest.strip_prefix("-. ")
            && let Some(end_rel) = after.find(".->")
        {
            let lbl = clean_label(&after[..end_rel]);
            return Some(EdgeMatch {
                start: i,
                end: i + 3 + end_rel + 3,
                label: (!lbl.is_empty()).then_some(lbl),
                style: EdgeStyle::Dotted,
                arrow_start: false,
                arrow_end: true,
            });
        }
        if let Some(after) = rest.strip_prefix("== ")
            && let Some(end_rel) = after.find("==>")
        {
            let lbl = clean_label(&after[..end_rel]);
            return Some(EdgeMatch {
                start: i,
                end: i + 3 + end_rel + 3,
                label: (!lbl.is_empty()).then_some(lbl),
                style: EdgeStyle::Thick,
                arrow_start: false,
                arrow_end: true,
            });
        }
        if let Some(after) = rest.strip_prefix("-- ") {
            if let Some(end_rel) = after.find("-->") {
                let lbl = clean_label(&after[..end_rel]);
                return Some(EdgeMatch {
                    start: i,
                    end: i + 3 + end_rel + 3,
                    label: (!lbl.is_empty()).then_some(lbl),
                    style: EdgeStyle::Solid,
                    arrow_start: false,
                    arrow_end: true,
                });
            }
            if let Some(end_rel) = after.find("---") {
                let lbl = clean_label(&after[..end_rel]);
                return Some(EdgeMatch {
                    start: i,
                    end: i + 3 + end_rel + 3,
                    label: (!lbl.is_empty()).then_some(lbl),
                    style: EdgeStyle::Solid,
                    arrow_start: false,
                    arrow_end: false,
                });
            }
        }

        // Only match `o--o` / `x--x` when preceded by whitespace (not part of an identifier like `foo--bar`).
        if matches!(ch, 'o' | 'x')
            && i > 0
            && !line[..i].chars().next_back().is_some_and(char::is_whitespace)
        {
            continue;
        }

        if let Some((tok_len, style, arrow_start, arrow_end)) = match_simple_connector(rest) {
            let mut end = i + tok_len;
            let mut label = None;
            let after = line[end..].trim_start();
            let ws_len = line[end..].len() - after.len();
            if let Some(after_pipe) = after.strip_prefix('|')
                && let Some(close_pipe) = after_pipe.find('|')
            {
                let lbl = clean_label(&after_pipe[..close_pipe]);
                if !lbl.is_empty() {
                    label = Some(lbl);
                }
                end += ws_len + 1 + close_pipe + 1;
            }
            return Some(EdgeMatch {
                start: i,
                end,
                label,
                style,
                arrow_start,
                arrow_end,
            });
        }
    }
    None
}

fn parse_flowchart(lines: &[&str], direction: Direction) -> Option<FlowGraph> {
    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<FlowEdge> = Vec::new();
    let mut finished_subgraphs: Vec<FlowSubgraph> = Vec::new();
    let mut open_subgraphs: Vec<FlowSubgraph> = Vec::new();

    for raw_line in lines {
        for stmt in split_outside_delimiters(raw_line, ';', true) {
            let s = stmt.trim();
            if s.is_empty() {
                continue;
            }
            let lower = s.to_ascii_lowercase();
            if lower.starts_with("classdef ")
                || lower.starts_with("class ")
                || lower.starts_with("style ")
                || lower.starts_with("linkstyle ")
                || lower.starts_with("click ")
                || lower.starts_with("direction ")
            {
                continue;
            }
            if let Some(rest) = s
                .strip_prefix("subgraph ")
                .or_else(|| s.strip_prefix("SUBGRAPH "))
            {
                if open_subgraphs.len() + finished_subgraphs.len() >= MAX_FLOW_SUBGRAPHS {
                    return None;
                }
                let title = if let Some(pos) = rest.find('[') {
                    clean_label(rest[pos + 1..].trim_end_matches(']'))
                } else {
                    clean_label(rest)
                };
                open_subgraphs.push(FlowSubgraph {
                    title: if title.is_empty() { "Group".to_owned() } else { title },
                    nodes: Vec::new(),
                });
                continue;
            }
            if lower == "end" {
                if let Some(sg) = open_subgraphs.pop()
                    && !sg.nodes.is_empty()
                {
                    finished_subgraphs.push(sg);
                }
                continue;
            }

            // Parse chained edges (`A --> B --> C`) or standalone node definition.
            let mut cursor = s;
            let mut prev_nodes: Option<Vec<String>> = None;
            let mut had_edge = false;
            while let Some(conn) = find_next_connector(cursor) {
                had_edge = true;
                let left_part = cursor[..conn.start].trim();
                let mut left_ids = Vec::new();
                if !left_part.is_empty() {
                    for part in split_outside_delimiters(left_part, '&', false) {
                        if let Some((id, lbl, sh)) = parse_node_token(part) {
                            if !upsert_node(
                                &mut nodes,
                                &mut index,
                                &id,
                                lbl,
                                sh,
                                &mut open_subgraphs,
                            ) {
                                return None;
                            }
                            left_ids.push(id);
                        }
                    }
                } else if let Some(prev) = prev_nodes.take() {
                    left_ids = prev;
                }

                let after = cursor[conn.end..].trim();
                let next_conn = find_next_connector(after);
                let right_part = match &next_conn {
                    Some(nc) => after[..nc.start].trim(),
                    None => after,
                };
                let mut right_ids = Vec::new();
                for part in split_outside_delimiters(right_part, '&', false) {
                    if let Some((id, lbl, sh)) = parse_node_token(part) {
                        if !upsert_node(
                            &mut nodes,
                            &mut index,
                            &id,
                            lbl,
                            sh,
                            &mut open_subgraphs,
                        ) {
                            return None;
                        }
                        right_ids.push(id);
                    }
                }

                let new_edges = left_ids.len().checked_mul(right_ids.len())?;
                let total_edges = edges.len().checked_add(new_edges)?;
                if total_edges > MAX_FLOW_EDGES {
                    return None;
                }

                for from in &left_ids {
                    for to in &right_ids {
                        edges.push(FlowEdge {
                            from: from.clone(),
                            to: to.clone(),
                            label: conn.label.clone(),
                            style: conn.style,
                            arrow_start: conn.arrow_start,
                            arrow_end: conn.arrow_end,
                        });
                    }
                }

                prev_nodes = Some(right_ids);
                if let Some(nc) = next_conn {
                    cursor = &after[nc.start..];
                } else {
                    break;
                }
            }

            if !had_edge
                && let Some((id, lbl, sh)) = parse_node_token(s)
                && !upsert_node(&mut nodes, &mut index, &id, lbl, sh, &mut open_subgraphs)
            {
                return None;
            }
        }
    }

    for sg in open_subgraphs {
        if !sg.nodes.is_empty() {
            finished_subgraphs.push(sg);
        }
    }

    if nodes.is_empty() {
        return None;
    }
    Some(FlowGraph {
        direction,
        nodes,
        edges,
        subgraphs: finished_subgraphs,
    })
}

fn parse_state_diagram(lines: &[&str]) -> Option<FlowGraph> {
    let mut direction = Direction::TopDown;
    let mut nodes: Vec<FlowNode> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<FlowEdge> = Vec::new();

    for &line in lines {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("direction ") {
            direction = parse_direction(line);
            continue;
        }
        if lower == "{" || lower == "}" || lower.starts_with("note ") || lower == "end note" {
            continue;
        }
        if let Some(rest) = line.strip_prefix("state ") {
            if let Some((desc, id)) = rest.split_once(" as ") {
                let id = id.trim().trim_end_matches('{').trim();
                let label = clean_label(desc);
                if !upsert_node(
                    &mut nodes,
                    &mut index,
                    id,
                    Some(label),
                    Some(NodeShape::Rounded),
                    &mut [],
                ) {
                    return None;
                }
            }
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once("-->") {
            let from_raw = lhs.trim();
            let (to_raw, label) = match rhs.split_once(':') {
                Some((t, l)) => (t.trim(), Some(clean_label(l)).filter(|s| !s.is_empty())),
                None => (rhs.trim(), None),
            };
            let from_id = if from_raw == "[*]" { "__start__" } else { from_raw };
            let to_id = if to_raw == "[*]" { "__end__" } else { to_raw };
            let from_ok = if from_id == "__start__" {
                upsert_node(
                    &mut nodes,
                    &mut index,
                    from_id,
                    Some(String::new()),
                    Some(NodeShape::StartEnd),
                    &mut [],
                )
            } else {
                upsert_node(
                    &mut nodes,
                    &mut index,
                    from_id,
                    None,
                    Some(NodeShape::Rounded),
                    &mut [],
                )
            };
            let to_ok = if to_id == "__end__" {
                upsert_node(
                    &mut nodes,
                    &mut index,
                    to_id,
                    Some(String::new()),
                    Some(NodeShape::StartEnd),
                    &mut [],
                )
            } else {
                upsert_node(
                    &mut nodes,
                    &mut index,
                    to_id,
                    None,
                    Some(NodeShape::Rounded),
                    &mut [],
                )
            };
            if !from_ok || !to_ok || edges.len() >= MAX_FLOW_EDGES {
                return None;
            }
            edges.push(FlowEdge {
                from: from_id.to_owned(),
                to: to_id.to_owned(),
                label,
                style: EdgeStyle::Solid,
                arrow_start: false,
                arrow_end: true,
            });
        } else if let Some((id, desc)) = line.split_once(':') {
            let id = id.trim();
            if !id.is_empty()
                && !id.contains(char::is_whitespace)
                && !upsert_node(
                    &mut nodes,
                    &mut index,
                    id,
                    Some(clean_label(desc)),
                    Some(NodeShape::Rounded),
                    &mut [],
                )
            {
                return None;
            }
        }
    }

    if nodes.is_empty() {
        return None;
    }
    Some(FlowGraph {
        direction,
        nodes,
        edges,
        subgraphs: Vec::new(),
    })
}

fn ensure_seq_participant(
    participants: &mut Vec<SeqParticipant>,
    index: &mut HashMap<String, usize>,
    id: &str,
    label: Option<String>,
    is_actor: bool,
) -> bool {
    let id = id.trim();
    if id.is_empty() {
        return true;
    }
    if let Some(&i) = index.get(id) {
        if let Some(lbl) = label
            && !lbl.is_empty()
        {
            participants[i].label = lbl;
        }
        if is_actor {
            participants[i].is_actor = true;
        }
    } else {
        if participants.len() >= MAX_SEQ_PARTICIPANTS {
            return false;
        }
        let i = participants.len();
        index.insert(id.to_owned(), i);
        participants.push(SeqParticipant {
            id: id.to_owned(),
            label: label.filter(|l| !l.is_empty()).unwrap_or_else(|| id.to_owned()),
            is_actor,
        });
    }
    true
}

fn parse_sequence(lines: &[&str]) -> Option<SequenceDiagram> {
    let mut participants: Vec<SeqParticipant> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut items: Vec<SeqItem> = Vec::new();

    let arrows: &[(&str, SeqArrowKind)] = &[
        ("-->>", SeqArrowKind::DottedArrow),
        ("->>", SeqArrowKind::SolidArrow),
        ("--x", SeqArrowKind::DottedCross),
        ("-x", SeqArrowKind::SolidCross),
        ("--)", SeqArrowKind::DottedArrow),
        ("-)", SeqArrowKind::SolidArrow),
        ("-->", SeqArrowKind::DottedLine),
        ("->", SeqArrowKind::SolidLine),
    ];

    for &line in lines {
        let lower = line.to_ascii_lowercase();
        // Control-flow frames (`alt`/`else`/`opt`/`loop`/`par`/`critical`/`break`/`rect`) carry
        // semantic branching/iteration that a flat sequence layout would misrepresent; fall back to
        // raw source instead of dropping them silently.
        if lower.starts_with("loop ")
            || lower.starts_with("alt ")
            || lower == "else"
            || lower.starts_with("else ")
            || lower.starts_with("opt ")
            || lower.starts_with("par ")
            || lower == "and"
            || lower.starts_with("and ")
            || lower.starts_with("critical ")
            || lower.starts_with("option ")
            || lower.starts_with("break ")
            || lower.starts_with("rect ")
            || lower == "end"
        {
            return None;
        }
        if lower == "autonumber"
            || lower.starts_with("activate ")
            || lower.starts_with("deactivate ")
        {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("participant ")
            .or_else(|| line.strip_prefix("actor "))
        {
            let is_actor = line.starts_with("actor ");
            let ok = if let Some((id, alias)) = rest.split_once(" as ") {
                ensure_seq_participant(
                    &mut participants,
                    &mut index,
                    id,
                    Some(clean_label(alias)),
                    is_actor,
                )
            } else {
                ensure_seq_participant(&mut participants, &mut index, rest, None, is_actor)
            };
            if !ok {
                return None;
            }
            continue;
        }
        if lower.starts_with("note ")
            && let Some((target_part, note_text)) = line.split_once(':')
        {
            let target_lower = target_part.to_ascii_lowercase();
            let who_raw = if let Some(pos) = target_lower.find(" over ") {
                &target_part[pos + 6..]
            } else if let Some(pos) = target_lower.find(" of ") {
                &target_part[pos + 4..]
            } else {
                ""
            };
            let mut who = Vec::new();
            for id in who_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if !ensure_seq_participant(&mut participants, &mut index, id, None, false) {
                    return None;
                }
                who.push(id.to_owned());
            }
            if !who.is_empty() {
                if items.len() >= MAX_SEQ_ITEMS {
                    return None;
                }
                items.push(SeqItem::Note {
                    participants: who,
                    text: clean_label(note_text),
                });
            }
            continue;
        }

        // Parse message line: `A->>B: Message`. Search only before the first `:` and choose the
        // earliest arrow (longest match on ties) so text like `pre-xfer` after `:` never matches.
        let header_part = line.split_once(':').map_or(line, |(h, _)| h);
        let mut best: Option<(usize, usize, SeqArrowKind)> = None;
        for &(tok, kind) in arrows {
            if let Some(pos) = header_part.find(tok) {
                let better = match best {
                    None => true,
                    Some((best_pos, best_len, _)) => {
                        pos < best_pos || (pos == best_pos && tok.len() > best_len)
                    }
                };
                if better {
                    best = Some((pos, tok.len(), kind));
                }
            }
        }
        if let Some((pos, tok_len, kind)) = best {
            let from = line[..pos].trim();
            let after = &line[pos + tok_len..];
            let (to_raw, msg) = match after.split_once(':') {
                Some((t, m)) => (t.trim(), clean_label(m)),
                None => (after.trim(), String::new()),
            };
            // Strip leading `+` / `-` activation shorthand on target participant.
            let to = to_raw.trim_start_matches(['+', '-']).trim();
            if !from.is_empty() && !to.is_empty() {
                if !ensure_seq_participant(&mut participants, &mut index, from, None, false)
                    || !ensure_seq_participant(&mut participants, &mut index, to, None, false)
                    || items.len() >= MAX_SEQ_ITEMS
                {
                    return None;
                }
                items.push(SeqItem::Message {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    label: msg,
                    kind,
                });
            }
        }
    }

    if participants.is_empty() || items.is_empty() {
        return None;
    }
    Some(SequenceDiagram {
        participants,
        items,
    })
}

/// Renders a parsed `MermaidDiagram` natively with Rune vector shapes & GPU text.
pub(crate) fn render_mermaid_diagram(
    diagram: &MermaidDiagram,
    block_key: &str,
    k: &Kit,
) -> El {
    match diagram {
        MermaidDiagram::Flowchart(graph) | MermaidDiagram::State(graph) => {
            render_flow_graph(graph, block_key, k)
        }
        MermaidDiagram::Sequence(seq) => render_sequence_diagram(seq, block_key, k),
    }
}

#[derive(Clone, Debug)]
struct NodeBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    shape: NodeShape,
    label: String,
    is_end: bool,
}

impl NodeBox {
    fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }
    fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }
}

fn measure_node(node: &FlowNode) -> (f32, f32) {
    if node.shape == NodeShape::StartEnd {
        return (22.0, 22.0);
    }
    let lines: Vec<&str> = node.label.lines().collect();
    let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
    let line_count = lines.len().max(1);
    let text_w = (max_chars as f32 * 7.4).clamp(48.0, 210.0);
    let text_h = line_count as f32 * 16.0;
    match node.shape {
        NodeShape::Diamond => ((text_w + 46.0).clamp(96.0, 230.0), (text_h + 36.0).clamp(54.0, 110.0)),
        NodeShape::Circle => {
            let side = (text_w.max(text_h) + 26.0).clamp(52.0, 128.0);
            (side, side)
        }
        _ => ((text_w + 28.0).clamp(84.0, 236.0), (text_h + 18.0).clamp(36.0, 96.0)),
    }
}

fn assign_layers(graph: &FlowGraph) -> Vec<usize> {
    let n = graph.nodes.len();
    let idx: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.as_str(), i))
        .collect();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for e in &graph.edges {
        if let (Some(&u), Some(&v)) = (idx.get(e.from.as_str()), idx.get(e.to.as_str()))
            && u != v
        {
            adj[u].push(v);
            indeg[v] += 1;
        }
    }

    // Kahn topological sweep with cycle breaking so back-edges never loop forever.
    let mut layers = vec![0usize; n];
    let mut visited = vec![false; n];
    let mut q: VecDeque<usize> = VecDeque::new();
    for (i, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            q.push_back(i);
        }
    }

    let mut processed = 0;
    while processed < n {
        if q.is_empty() {
            // Break cycle by picking first unvisited node with smallest indegree.
            if let Some((next, _)) = (0..n)
                .filter(|&i| !visited[i])
                .map(|i| (i, indeg[i]))
                .min_by_key(|&(_, d)| d)
            {
                q.push_back(next);
            } else {
                break;
            }
        }
        while let Some(u) = q.pop_front() {
            if visited[u] {
                continue;
            }
            visited[u] = true;
            processed += 1;
            for &v in &adj[u] {
                if !visited[v] {
                    layers[v] = layers[v].max(layers[u] + 1);
                    indeg[v] = indeg[v].saturating_sub(1);
                    if indeg[v] == 0 {
                        q.push_back(v);
                    }
                }
            }
        }
    }
    layers
}

fn sample_cubic(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], steps: usize) -> Vec<[f32; 2]> {
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        pts.push([
            uu * u * p0[0] + 3.0 * uu * t * p1[0] + 3.0 * u * tt * p2[0] + tt * t * p3[0],
            uu * u * p0[1] + 3.0 * uu * t * p1[1] + 3.0 * u * tt * p2[1] + tt * t * p3[1],
        ]);
    }
    pts
}

fn draw_arrowhead(shape: Shape, tip: [f32; 2], from: [f32; 2], size: f32, color: Color) -> Shape {
    let dx = tip[0] - from[0];
    let dy = tip[1] - from[1];
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let base = [tip[0] - ux * size, tip[1] - uy * size];
    let half_w = size * 0.45;
    let left = [base[0] + px * half_w, base[1] + py * half_w];
    let right = [base[0] - px * half_w, base[1] - py * half_w];
    shape.fill(vec![tip, left, right], color)
}

fn draw_dashed_polyline(mut shape: Shape, pts: &[[f32; 2]], width: f32, color: Color) -> Shape {
    for pair in pts.chunks(2) {
        if pair.len() == 2 {
            shape = shape.segment(pair[0], pair[1], width, LineCap::Round, color);
        }
    }
    shape
}

fn draw_circle_points(cx: f32, cy: f32, r: f32, segments: usize) -> Vec<[f32; 2]> {
    (0..segments)
        .map(|i| {
            let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

fn render_flow_graph(graph: &FlowGraph, block_key: &str, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let layers = assign_layers(graph);
    let max_layer = layers.iter().copied().max().unwrap_or(0);
    let mut cols_by_layer: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (i, &layer) in layers.iter().enumerate() {
        cols_by_layer[layer].push(i);
    }

    // Simple barycenter ordering to reduce edge crossings.
    let idx_map: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
    for e in &graph.edges {
        if let (Some(&u), Some(&v)) = (idx_map.get(e.from.as_str()), idx_map.get(e.to.as_str()))
            && u != v
        {
            parents[v].push(u);
        }
    }
    let mut pos_in_layer = vec![0usize; graph.nodes.len()];
    for _ in 0..2 {
        for layer in &mut cols_by_layer {
            for (pos, &node_idx) in layer.iter().enumerate() {
                pos_in_layer[node_idx] = pos;
            }
        }
        for layer in cols_by_layer.iter_mut().skip(1) {
            layer.sort_by(|&a, &b| {
                let score = |u: usize| -> f32 {
                    if parents[u].is_empty() {
                        pos_in_layer[u] as f32
                    } else {
                        let sum: usize = parents[u].iter().map(|&p| pos_in_layer[p]).sum();
                        sum as f32 / parents[u].len() as f32
                    }
                };
                score(a)
                    .partial_cmp(&score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
    }

    let sizes: Vec<(f32, f32)> = graph.nodes.iter().map(measure_node).collect();
    let horizontal = matches!(graph.direction, Direction::LeftRight | Direction::RightLeft);
    let reversed = matches!(graph.direction, Direction::BottomTop | Direction::RightLeft);
    let has_edge_labels = graph.edges.iter().any(|e| e.label.is_some());
    let rank_gap = if horizontal {
        if has_edge_labels { 76.0 } else { 52.0 }
    } else if has_edge_labels {
        56.0
    } else {
        40.0
    };
    let cross_gap = 26.0;
    let pad = if graph.subgraphs.is_empty() { 20.0 } else { 36.0 };

    // Compute per-layer primary extent & cross extent.
    let layer_order: Vec<usize> = if reversed {
        (0..=max_layer).rev().collect()
    } else {
        (0..=max_layer).collect()
    };

    let mut layer_primary = vec![0.0f32; max_layer + 1];
    let mut layer_cross = vec![0.0f32; max_layer + 1];
    for &l in &layer_order {
        let members = &cols_by_layer[l];
        let mut p_max = 0.0f32;
        let mut c_sum = 0.0f32;
        for (mi, &ni) in members.iter().enumerate() {
            let (w, h) = sizes[ni];
            let (p, cr) = if horizontal { (w, h) } else { (h, w) };
            p_max = p_max.max(p);
            c_sum += cr;
            if mi > 0 {
                c_sum += cross_gap;
            }
        }
        layer_primary[l] = p_max;
        layer_cross[l] = c_sum;
    }

    let max_cross = layer_cross.iter().copied().fold(0.0f32, f32::max);
    let mut primary_cursor = pad;
    let mut boxes: Vec<Option<NodeBox>> = vec![None; graph.nodes.len()];
    let incoming_set: HashSet<&str> = graph.edges.iter().map(|e| e.to.as_str()).collect();

    for &l in &layer_order {
        let members = &cols_by_layer[l];
        let cross_start = pad + (max_cross - layer_cross[l]) * 0.5;
        let mut cross_cursor = cross_start;
        let p_slot = layer_primary[l];
        for &ni in members {
            let (w, h) = sizes[ni];
            let (x, y) = if horizontal {
                (primary_cursor + (p_slot - w) * 0.5, cross_cursor)
            } else {
                (cross_cursor, primary_cursor + (p_slot - h) * 0.5)
            };
            let node = &graph.nodes[ni];
            let is_end = node.shape == NodeShape::StartEnd
                && (node.id == "__end__" || incoming_set.contains(node.id.as_str()));
            boxes[ni] = Some(NodeBox {
                x,
                y,
                w,
                h,
                shape: node.shape,
                label: node.label.clone(),
                is_end,
            });
            cross_cursor += (if horizontal { h } else { w }) + cross_gap;
        }
        primary_cursor += p_slot + rank_gap;
    }

    let total_primary = (primary_cursor - rank_gap + pad).max(120.0);
    let total_cross = (max_cross + pad * 2.0).max(100.0);
    let (mut total_w, mut total_h) = if horizontal {
        (total_primary, total_cross)
    } else {
        (total_cross, total_primary)
    };

    let mut boxes: Vec<NodeBox> = boxes
        .into_iter()
        .map(|b| b.expect("every node placed"))
        .collect();

    // Compute subgraph rects.
    let mut sg_rects: Vec<(String, [f32; 4])> = graph
        .subgraphs
        .iter()
        .filter_map(|sg| {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for nid in &sg.nodes {
                if let Some(&ni) = idx_map.get(nid.as_str()) {
                    let b = &boxes[ni];
                    min_x = min_x.min(b.x);
                    min_y = min_y.min(b.y);
                    max_x = max_x.max(b.x + b.w);
                    max_y = max_y.max(b.y + b.h);
                }
            }
            if !min_x.is_finite() {
                return None;
            }
            Some((
                sg.title.clone(),
                [min_x - 14.0, min_y - 26.0, (max_x - min_x) + 28.0, (max_y - min_y) + 40.0],
            ))
        })
        .collect();

    // Compute edge geometry and label anchor positions.
    struct RenderedEdge {
        pts: Vec<[f32; 2]>,
        style: EdgeStyle,
        arrow_start: bool,
        arrow_end: bool,
        label: Option<(String, [f32; 2])>,
    }

    let mut rendered_edges = Vec::with_capacity(graph.edges.len());
    for e in &graph.edges {
        let (Some(&u), Some(&v)) = (idx_map.get(e.from.as_str()), idx_map.get(e.to.as_str()))
        else {
            continue;
        };
        let a = &boxes[u];
        let b = &boxes[v];
        let (pts, mid) = if u == v {
            // Self-loop arc on right side of node.
            let p0 = [a.x + a.w, a.cy() - 8.0];
            let p3 = [a.x + a.w, a.cy() + 8.0];
            let p1 = [a.x + a.w + 34.0, a.cy() - 22.0];
            let p2 = [a.x + a.w + 34.0, a.cy() + 22.0];
            let pts = sample_cubic(p0, p1, p2, p3, 18);
            (pts, [a.x + a.w + 30.0, a.cy()])
        } else if horizontal {
            let forward = b.cx() >= a.cx();
            let p0 = if forward {
                [a.x + a.w, a.cy()]
            } else {
                [a.x, a.cy()]
            };
            let p3 = if forward {
                [b.x, b.cy()]
            } else {
                [b.x + b.w, b.cy()]
            };
            let dx = (p3[0] - p0[0]).abs().max(24.0) * 0.45;
            let (p1, p2) = if forward {
                ([p0[0] + dx, p0[1]], [p3[0] - dx, p3[1]])
            } else {
                let bow = 28.0;
                ([p0[0] - dx * 0.5, p0[1] - bow], [p3[0] + dx * 0.5, p3[1] - bow])
            };
            let pts = sample_cubic(p0, p1, p2, p3, 20);
            let m = pts[pts.len() / 2];
            (pts, m)
        } else {
            let forward = b.cy() >= a.cy();
            let p0 = if forward {
                [a.cx(), a.y + a.h]
            } else {
                [a.cx(), a.y]
            };
            let p3 = if forward {
                [b.cx(), b.y]
            } else {
                [b.cx(), b.y + b.h]
            };
            let dy = (p3[1] - p0[1]).abs().max(22.0) * 0.45;
            let (p1, p2) = if forward {
                ([p0[0], p0[1] + dy], [p3[0], p3[1] - dy])
            } else {
                let bow = 30.0;
                ([p0[0] + bow, p0[1] - dy * 0.5], [p3[0] + bow, p3[1] + dy * 0.5])
            };
            let pts = sample_cubic(p0, p1, p2, p3, 20);
            let m = pts[pts.len() / 2];
            (pts, m)
        };
        rendered_edges.push(RenderedEdge {
            pts,
            style: e.style,
            arrow_start: e.arrow_start,
            arrow_end: e.arrow_end,
            label: e.label.clone().map(|l| (l, mid)),
        });
    }

    // Expand & shift canvas bounds so self-loops, back-edge bows, and edge labels never clip.
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;
    for b in &boxes {
        min_x = min_x.min(b.x);
        min_y = min_y.min(b.y);
        max_x = max_x.max(b.x + b.w);
        max_y = max_y.max(b.y + b.h);
    }
    for (_, r) in &sg_rects {
        min_x = min_x.min(r[0]);
        min_y = min_y.min(r[1]);
        max_x = max_x.max(r[0] + r[2]);
        max_y = max_y.max(r[1] + r[3]);
    }
    for e in &rendered_edges {
        for p in &e.pts {
            min_x = min_x.min(p[0] - 8.0);
            min_y = min_y.min(p[1] - 8.0);
            max_x = max_x.max(p[0] + 8.0);
            max_y = max_y.max(p[1] + 8.0);
        }
        if let Some((lbl, mid)) = &e.label {
            let est_w = (lbl.chars().count() as f32 * 6.5 + 14.0).clamp(32.0, 180.0);
            min_x = min_x.min(mid[0] - est_w * 0.5);
            min_y = min_y.min(mid[1] - 12.0);
            max_x = max_x.max(mid[0] + est_w * 0.5);
            max_y = max_y.max(mid[1] + 12.0);
        }
    }
    if min_x.is_finite() && min_y.is_finite() {
        let shift_x = (pad - min_x).max(0.0);
        let shift_y = (pad - min_y).max(0.0);
        if shift_x > 0.0 || shift_y > 0.0 {
            for b in &mut boxes {
                b.x += shift_x;
                b.y += shift_y;
            }
            for (_, r) in &mut sg_rects {
                r[0] += shift_x;
                r[1] += shift_y;
            }
            for e in &mut rendered_edges {
                for p in &mut e.pts {
                    p[0] += shift_x;
                    p[1] += shift_y;
                }
                if let Some((_, mid)) = &mut e.label {
                    mid[0] += shift_x;
                    mid[1] += shift_y;
                }
            }
        }
        total_w = total_w.max(max_x + shift_x + pad);
        total_h = total_h.max(max_y + shift_y + pad);
    }

    let sg_fill = if dark { c.layer_02.alpha(0.32) } else { c.layer_02.alpha(0.55) };
    let sg_border = c.border_base;
    let node_fill = if dark { c.layer_02 } else { c.bg_base };
    let node_border = c.border_strong;
    let accent_fill = c.bg_accent.alpha(if dark { 0.16 } else { 0.10 });
    let accent_border = c.bg_accent.alpha(0.65);
    let edge_color = c.text_muted;
    let start_color = c.text_strong;
    let bg_base = c.bg_base;

    let canvas_boxes = boxes.clone();
    let canvas_sgs: Vec<[f32; 4]> = sg_rects.iter().map(|(_, r)| *r).collect();
    let canvas_edges: Vec<(Vec<[f32; 2]>, EdgeStyle, bool, bool)> = rendered_edges
        .iter()
        .map(|e| (e.pts.clone(), e.style, e.arrow_start, e.arrow_end))
        .collect();

    let vector_layer = canvas_with(move |_, _| {
        let mut sh = Shape::new();

        // 1. Subgraph containers
        for rect in &canvas_sgs {
            sh = sh.rounded_rect(*rect, 10.0, sg_fill);
            let border_pts = vec![
                [rect[0], rect[1]],
                [rect[0] + rect[2], rect[1]],
                [rect[0] + rect[2], rect[1] + rect[3]],
                [rect[0], rect[1] + rect[3]],
            ];
            sh = sh.stroke_with(border_pts, true, 1.0, LineCap::Round, sg_border);
        }

        // 2. Edges & arrowheads
        for (pts, style, arrow_start, arrow_end) in &canvas_edges {
            if pts.len() < 2 {
                continue;
            }
            let width = match style {
                EdgeStyle::Thick => 2.5,
                EdgeStyle::Solid | EdgeStyle::Dotted => 1.5,
            };
            sh = match style {
                EdgeStyle::Dotted => draw_dashed_polyline(sh, pts, width, edge_color),
                EdgeStyle::Solid | EdgeStyle::Thick => sh.stroke(pts.clone(), width, edge_color),
            };
            if *arrow_end {
                let tip = pts[pts.len() - 1];
                let prev = pts[pts.len().saturating_sub(2)];
                sh = draw_arrowhead(sh, tip, prev, 7.5, edge_color);
            }
            if *arrow_start {
                let tip = pts[0];
                let next = pts[1];
                sh = draw_arrowhead(sh, tip, next, 7.5, edge_color);
            }
        }

        // 3. Nodes
        for b in &canvas_boxes {
            match b.shape {
                NodeShape::StartEnd => {
                    let r = b.w.min(b.h) * 0.5;
                    if b.is_end {
                        let outer = draw_circle_points(b.cx(), b.cy(), r, 24);
                        sh = sh.fill(outer.clone(), bg_base);
                        sh = sh.stroke_with(outer, true, 1.8, LineCap::Round, start_color);
                        let inner = draw_circle_points(b.cx(), b.cy(), r * 0.55, 20);
                        sh = sh.fill(inner, start_color);
                    } else {
                        let dot = draw_circle_points(b.cx(), b.cy(), r * 0.72, 24);
                        sh = sh.fill(dot, start_color);
                    }
                }
                NodeShape::Diamond => {
                    let pts = vec![
                        [b.cx(), b.y],
                        [b.x + b.w, b.cy()],
                        [b.cx(), b.y + b.h],
                        [b.x, b.cy()],
                    ];
                    sh = sh.fill(pts.clone(), accent_fill);
                    sh = sh.stroke_with(pts, true, 1.3, LineCap::Round, accent_border);
                }
                NodeShape::Circle => {
                    let r = b.w.min(b.h) * 0.5;
                    let pts = draw_circle_points(b.cx(), b.cy(), r, 32);
                    sh = sh.fill(pts.clone(), node_fill);
                    sh = sh.stroke_with(pts, true, 1.3, LineCap::Round, node_border);
                }
                NodeShape::Stadium => {
                    let r = b.h * 0.5;
                    sh = sh.rounded_rect([b.x - 1.0, b.y - 1.0, b.w + 2.0, b.h + 2.0], r, accent_border);
                    sh = sh.rounded_rect([b.x, b.y, b.w, b.h], r, node_fill);
                }
                NodeShape::Subroutine => {
                    sh = sh.rounded_rect([b.x - 1.0, b.y - 1.0, b.w + 2.0, b.h + 2.0], 6.0, node_border);
                    sh = sh.rounded_rect([b.x, b.y, b.w, b.h], 5.0, node_fill);
                    sh = sh.segment([b.x + 8.0, b.y], [b.x + 8.0, b.y + b.h], 1.0, LineCap::Butt, node_border);
                    sh = sh.segment(
                        [b.x + b.w - 8.0, b.y],
                        [b.x + b.w - 8.0, b.y + b.h],
                        1.0,
                        LineCap::Butt,
                        node_border,
                    );
                }
                NodeShape::Rect | NodeShape::Rounded => {
                    let r = if b.shape == NodeShape::Rounded { 10.0 } else { 5.0 };
                    sh = sh.rounded_rect([b.x - 1.0, b.y - 1.0, b.w + 2.0, b.h + 2.0], r + 1.0, node_border);
                    sh = sh.rounded_rect([b.x, b.y, b.w, b.h], r, node_fill);
                }
            }
        }
        sh
    })
    .w(total_w)
    .h(total_h);

    let mut stage = el()
        .key(format!("mermaid-diagram/{block_key}"))
        .w(total_w)
        .h(total_h)
        .shrink_by(0.0)
        .child(vector_layer);

    // Subgraph titles
    for (title, rect) in sg_rects {
        stage = stage.child(
            text(title)
                .font(meta_font(k))
                .color(c.text_muted)
                .pin(Some(rect[0] + 10.0), Some(rect[1] + 6.0), None, None),
        );
    }

    // Node labels
    for b in boxes {
        if b.label.is_empty() {
            continue;
        }
        let pad_x = if b.shape == NodeShape::Diamond { 14.0 } else { 8.0 };
        stage = stage.child(
            el()
                .w(b.w)
                .h(b.h)
                .px(pad_x)
                .center()
                .pin(Some(b.x), Some(b.y), None, None)
                .child(
                    text(b.label)
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .wrap(),
                ),
        );
    }

    // Edge label pills
    for e in rendered_edges {
        if let Some((lbl, mid)) = e.label {
            let est_w = (lbl.chars().count() as f32 * 6.5 + 14.0).clamp(32.0, 180.0);
            stage = stage.child(
                el()
                    .px(5.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(c.layer_01.alpha(0.92))
                    .border(1.0, c.border_weak)
                    .pin(Some((mid[0] - est_w * 0.5).max(4.0)), Some((mid[1] - 10.0).max(4.0)), None, None)
                    .child(text(lbl).font(meta_font(k)).color(c.text_muted)),
            );
        }
    }

    stage
}

fn render_sequence_diagram(seq: &SequenceDiagram, block_key: &str, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let pad = 20.0;
    let header_h = 34.0;
    let row_h = 44.0;
    let p_count = seq.participants.len();
    let p_widths: Vec<f32> = seq
        .participants
        .iter()
        .map(|p| (p.label.chars().count() as f32 * 7.6 + 26.0).clamp(88.0, 180.0))
        .collect();
    let col_gap = 44.0;
    let mut col_cx = Vec::with_capacity(p_count);
    let mut x_cursor = pad;
    for &w in &p_widths {
        col_cx.push(x_cursor + w * 0.5);
        x_cursor += w + col_gap;
    }
    let idx: HashMap<&str, usize> = seq
        .participants
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.as_str(), i))
        .collect();
    let show_bottom_headers = seq.items.len() >= 5;
    let top_y = pad;
    let lifeline_top = top_y + header_h;
    let items_h = seq.items.len() as f32 * row_h + 20.0;
    let lifeline_bot = lifeline_top + items_h;
    let total_w = (x_cursor - col_gap + pad + 36.0).max(220.0);
    let total_h = lifeline_bot + if show_bottom_headers { header_h + pad } else { pad };

    let node_fill = if dark { c.layer_02 } else { c.bg_base };
    let actor_fill = c.bg_accent.alpha(if dark { 0.16 } else { 0.10 });
    let node_border = c.border_strong;
    let actor_border = c.bg_accent.alpha(0.65);
    let lifeline_color = c.border_base;
    let arrow_color = c.text_muted;
    let note_fill = c.warning.fg.alpha(if dark { 0.12 } else { 0.10 });
    let note_border = c.warning.fg.alpha(0.45);

    let canvas_cx = col_cx.clone();
    let canvas_pw = p_widths.clone();
    let canvas_actors: Vec<bool> = seq.participants.iter().map(|p| p.is_actor).collect();
    let canvas_items: Vec<SeqItem> = seq.items.clone();
    let canvas_idx: HashMap<String, usize> = seq
        .participants
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.clone(), i))
        .collect();

    let vector_layer = canvas_with(move |_, _| {
        let mut sh = Shape::new();

        // Lifelines (dashed vertical lines)
        for &cx in &canvas_cx {
            let mut y = lifeline_top + 4.0;
            while y < lifeline_bot - 4.0 {
                let y2 = (y + 5.0).min(lifeline_bot);
                sh = sh.segment([cx, y], [cx, y2], 1.2, LineCap::Butt, lifeline_color);
                y += 10.0;
            }
        }

        // Participant header boxes (top, and optionally bottom)
        let header_ys: Vec<f32> = if show_bottom_headers {
            vec![top_y, lifeline_bot]
        } else {
            vec![top_y]
        };
        for hy in header_ys {
            for (i, &cx) in canvas_cx.iter().enumerate() {
                let w = canvas_pw[i];
                let x = cx - w * 0.5;
                let (fill, border, r) = if canvas_actors[i] {
                    (actor_fill, actor_border, header_h * 0.5)
                } else {
                    (node_fill, node_border, 6.0)
                };
                sh = sh.rounded_rect([x - 1.0, hy - 1.0, w + 2.0, header_h + 2.0], r + 1.0, border);
                sh = sh.rounded_rect([x, hy, w, header_h], r, fill);
            }
        }

        // Sequence messages & notes
        for (row_idx, item) in canvas_items.iter().enumerate() {
            let y = lifeline_top + 28.0 + row_idx as f32 * row_h;
            match item {
                SeqItem::Message { from, to, kind, .. } => {
                    let (Some(&fi), Some(&ti)) = (canvas_idx.get(from), canvas_idx.get(to)) else {
                        continue;
                    };
                    let x1 = canvas_cx[fi];
                    let x2 = canvas_cx[ti];
                    let dotted = matches!(
                        kind,
                        SeqArrowKind::DottedArrow | SeqArrowKind::DottedLine | SeqArrowKind::DottedCross
                    );
                    if fi == ti {
                        let loop_pts = vec![
                            [x1, y - 6.0],
                            [x1 + 32.0, y - 6.0],
                            [x1 + 32.0, y + 12.0],
                            [x1 + 2.0, y + 12.0],
                        ];
                        sh = if dotted {
                            draw_dashed_polyline(sh, &loop_pts, 1.5, arrow_color)
                        } else {
                            sh.stroke(loop_pts, 1.5, arrow_color)
                        };
                        sh = draw_arrowhead(sh, [x1 + 2.0, y + 12.0], [x1 + 32.0, y + 12.0], 7.0, arrow_color);
                    } else {
                        if dotted {
                            let steps = ((x2 - x1).abs() / 6.0).ceil().max(4.0) as usize;
                            let pts: Vec<[f32; 2]> = (0..=steps)
                                .map(|s| [x1 + (x2 - x1) * (s as f32 / steps as f32), y])
                                .collect();
                            sh = draw_dashed_polyline(sh, &pts, 1.5, arrow_color);
                        } else {
                            sh = sh.segment([x1, y], [x2, y], 1.5, LineCap::Round, arrow_color);
                        }
                        match kind {
                            SeqArrowKind::SolidArrow | SeqArrowKind::DottedArrow => {
                                sh = draw_arrowhead(sh, [x2, y], [x1, y], 7.5, arrow_color);
                            }
                            SeqArrowKind::SolidCross | SeqArrowKind::DottedCross => {
                                let d = 4.5;
                                sh = sh.segment([x2 - d, y - d], [x2 + d, y + d], 1.6, LineCap::Round, arrow_color);
                                sh = sh.segment([x2 - d, y + d], [x2 + d, y - d], 1.6, LineCap::Round, arrow_color);
                            }
                            SeqArrowKind::SolidLine | SeqArrowKind::DottedLine => {}
                        }
                    }
                }
                SeqItem::Note { participants, .. } => {
                    let xs: Vec<f32> = participants
                        .iter()
                        .filter_map(|p| canvas_idx.get(p).map(|&i| canvas_cx[i]))
                        .collect();
                    if xs.is_empty() {
                        continue;
                    }
                    let min_x = xs.iter().copied().fold(f32::INFINITY, f32::min) - 56.0;
                    let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max) + 56.0;
                    let rect = [min_x.max(6.0), y - 13.0, (max_x - min_x).max(112.0), 26.0];
                    sh = sh.rounded_rect([rect[0] - 1.0, rect[1] - 1.0, rect[2] + 2.0, rect[3] + 2.0], 6.0, note_border);
                    sh = sh.rounded_rect(rect, 5.0, note_fill);
                }
            }
        }

        sh
    })
    .w(total_w)
    .h(total_h);

    let mut stage = el()
        .key(format!("mermaid-diagram/{block_key}"))
        .w(total_w)
        .h(total_h)
        .shrink_by(0.0)
        .child(vector_layer);

    let header_ys: Vec<f32> = if show_bottom_headers {
        vec![top_y, lifeline_bot]
    } else {
        vec![top_y]
    };
    for hy in header_ys {
        for (i, p) in seq.participants.iter().enumerate() {
            let w = p_widths[i];
            let x = col_cx[i] - w * 0.5;
            stage = stage.child(
                el()
                    .w(w)
                    .h(header_h)
                    .px(8.0)
                    .center()
                    .pin(Some(x), Some(hy), None, None)
                    .child(
                        text(p.label.clone())
                            .font(k.ty.small_medium)
                            .color(c.text_strong)
                            .truncate(),
                    ),
            );
        }
    }

    for (row_idx, item) in seq.items.iter().enumerate() {
        let y = lifeline_top + 28.0 + row_idx as f32 * row_h;
        match item {
            SeqItem::Message { from, to, label, .. } if !label.is_empty() => {
                let (Some(&fi), Some(&ti)) = (idx.get(from.as_str()), idx.get(to.as_str())) else {
                    continue;
                };
                if fi == ti {
                    stage = stage.child(
                        text(label.clone())
                            .font(meta_font(k))
                            .color(c.text_base)
                            .pin(Some(col_cx[fi] + 38.0), Some(y - 7.0), None, None),
                    );
                } else {
                    let left = col_cx[fi].min(col_cx[ti]);
                    let span = (col_cx[fi] - col_cx[ti]).abs();
                    stage = stage.child(
                        el()
                            .w(span)
                            .h(18.0)
                            .center()
                            .pin(Some(left), Some(y - 20.0), None, None)
                            .child(
                                text(label.clone())
                                    .font(meta_font(k))
                                    .color(c.text_base)
                                    .truncate(),
                            ),
                    );
                }
            }
            SeqItem::Note { participants, text: note_text } => {
                let xs: Vec<f32> = participants
                    .iter()
                    .filter_map(|p| idx.get(p.as_str()).map(|&i| col_cx[i]))
                    .collect();
                if xs.is_empty() {
                    continue;
                }
                let min_x = (xs.iter().copied().fold(f32::INFINITY, f32::min) - 56.0).max(6.0);
                let max_x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max) + 56.0;
                let w = (max_x - min_x).max(112.0);
                stage = stage.child(
                    el()
                        .w(w)
                        .h(26.0)
                        .px(8.0)
                        .center()
                        .pin(Some(min_x), Some(y - 13.0), None, None)
                        .child(
                            text(note_text.clone())
                                .font(meta_font(k))
                                .color(c.text_strong)
                                .truncate(),
                        ),
                );
            }
            _ => {}
        }
    }

    stage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flowchart_with_shapes_labels_and_subgraphs() {
        let src = r#"
flowchart LR
    subgraph Backend
        A[API Gateway] --> B{"Auth OK?"}
        B -->|Yes| C((Worker))
        B -.->|No| D([Reject])
    end
"#;
        let parsed = parse_mermaid(src).expect("flowchart parses");
        let MermaidDiagram::Flowchart(g) = parsed else {
            panic!("expected flowchart");
        };
        assert_eq!(g.direction, Direction::LeftRight);
        assert_eq!(g.nodes.len(), 4);
        assert_eq!(g.edges.len(), 2 + 1);
        assert_eq!(g.subgraphs.len(), 1);
        assert_eq!(g.subgraphs[0].title, "Backend");
        assert_eq!(g.nodes[1].shape, NodeShape::Diamond);
        assert_eq!(g.nodes[1].label, "Auth OK?");
        assert_eq!(g.nodes[2].shape, NodeShape::Circle);
        assert_eq!(g.nodes[3].shape, NodeShape::Stadium);
        assert_eq!(g.edges[1].label.as_deref(), Some("Yes"));
        assert_eq!(g.edges[2].style, EdgeStyle::Dotted);
    }

    #[test]
    fn parses_sequence_diagram_with_actors_and_notes() {
        let src = r#"
sequenceDiagram
    actor U as User
    participant S as Server
    U->>S: POST /login
    Note over U,S: Verifies credentials
    S-->>U: 200 OK
    S->>S: Audit log
"#;
        let parsed = parse_mermaid(src).expect("sequence parses");
        let MermaidDiagram::Sequence(seq) = parsed else {
            panic!("expected sequence");
        };
        assert_eq!(seq.participants.len(), 2);
        assert!(seq.participants[0].is_actor);
        assert_eq!(seq.participants[0].label, "User");
        assert_eq!(seq.items.len(), 4);
    }

    #[test]
    fn parses_state_diagram_v2() {
        let src = r#"
stateDiagram-v2
    [*] --> Idle
    Idle --> Running : start
    Running --> [*] : done
"#;
        let parsed = parse_mermaid(src).expect("state diagram parses");
        let MermaidDiagram::State(g) = parsed else {
            panic!("expected state diagram");
        };
        assert_eq!(g.nodes.len(), 4);
        assert_eq!(g.edges.len(), 3);
        assert_eq!(g.edges[1].label.as_deref(), Some("start"));
    }

    #[test]
    fn unsupported_diagram_returns_none_for_clean_source_fallback() {
        assert!(parse_mermaid("gantt\n  title Schedule").is_none());
        assert!(parse_mermaid("").is_none());
    }

    #[test]
    fn non_ascii_unicode_in_flowchart_never_panics_and_parses_cleanly() {
        let cjk = parse_mermaid("flowchart TD\n  开始 --> 结束").expect("CJK ids parse");
        let MermaidDiagram::Flowchart(g) = cjk else {
            panic!("expected flowchart");
        };
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.nodes[0].id, "开始");
        assert_eq!(g.nodes[1].id, "结束");

        let accented = parse_mermaid("flowchart LR\n  Start --> Café --> B").expect("accented parses");
        let MermaidDiagram::Flowchart(g2) = accented else {
            panic!("expected flowchart");
        };
        assert_eq!(g2.nodes.len(), 3);
        assert_eq!(g2.edges.len(), 2);

        let cat = parse_mermaid("flowchart TD\n  猫 --> B").expect("single CJK char parses");
        let MermaidDiagram::Flowchart(g3) = cat else {
            panic!("expected flowchart");
        };
        assert_eq!(g3.nodes.len(), 2);
        assert_eq!(g3.edges.len(), 1);

        // Non-ASCII arrow outside quotes/brackets should never panic on UTF-8 boundary slicing.
        let _ = parse_mermaid("flowchart TD\n  A[Start] → B[End]");
        let _ = parse_mermaid("flowchart TD\n  🚀 --> B");
    }

    #[test]
    fn flowchart_preserves_ampersand_semicolon_entities_class_suffix_and_extended_arrows() {
        let src = r#"
flowchart LR
    A["Save & exit"] ---> B[Q&A]
    B --o C[Tom &amp; Jerry]:::hot
    C --x D["x; y"]
"#;
        let MermaidDiagram::Flowchart(g) = parse_mermaid(src).expect("flowchart parses") else {
            panic!("expected flowchart");
        };
        assert_eq!(g.nodes.len(), 4);
        assert_eq!(g.edges.len(), 3);
        assert_eq!(g.nodes[0].label, "Save & exit");
        assert_eq!(g.nodes[1].label, "Q&A");
        assert_eq!(g.nodes[2].label, "Tom & Jerry");
        assert_eq!(g.nodes[3].label, "x; y");
    }

    #[test]
    fn sequence_diagram_matches_arrow_before_colon_and_rejects_control_frames() {
        let src = "sequenceDiagram\n  A-->B: pre-xfer\n  B->>A: post-xfer";
        let MermaidDiagram::Sequence(seq) = parse_mermaid(src).expect("sequence parses") else {
            panic!("expected sequence");
        };
        assert_eq!(seq.participants.len(), 2);
        assert_eq!(seq.participants[0].id, "A");
        assert_eq!(seq.participants[1].id, "B");
        assert_eq!(seq.items.len(), 2);

        // Unsupported alt/else/loop frames must fall back to raw source rather than flatten branches.
        let alt = "sequenceDiagram\n  A->>B: req\n  alt ok\n    B-->>A: 200\n  else err\n    B-->>A: 500\n  end";
        assert!(parse_mermaid(alt).is_none());
        let looped = "sequenceDiagram\n  loop retry\n    A->>B: ping\n  end";
        assert!(parse_mermaid(looped).is_none());
    }

    #[test]
    fn mermaid_budgets_reject_cartesian_explosion_and_oversized_input() {
        // 50 nodes on each side of & would create 2,500 edges (> MAX_FLOW_EDGES = 200).
        let lhs: Vec<String> = (0..50).map(|i| format!("L{i}")).collect();
        let rhs: Vec<String> = (0..50).map(|i| format!("R{i}")).collect();
        let bomb = format!("flowchart TD\n  {} --> {}", lhs.join(" & "), rhs.join(" & "));
        assert!(parse_mermaid(&bomb).is_none());

        // >16 KB input falls back to raw source immediately.
        let huge = format!("flowchart TD\n  A --> B\n{}", " ".repeat(20_000));
        assert!(parse_mermaid(&huge).is_none());
    }
}
