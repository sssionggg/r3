#![forbid(unsafe_code)]

//! What is on screen, as the agent is told it: the keys of the elements, one inside another. Only
//! keys, never what the elements say, since that is the user's.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use rune::El;

use crate::custom::protect::is_protected;

/// The elements of all of r3, whether they are on screen or not, so that the agent can be asked for
/// a change to any of them from anywhere. A test keeps it right: see `the_map_is_right`.
pub const MAP: &str = include_str!("map.txt");

/// What comes before the user's data in keys that have no slash between the two.
const DATA_AFTER: [&str; 9] = [
    "file-code-editor-",
    "file-code-view-",
    "jump-pr-",
    "jump-issue-",
    "jump-",
    "new-in-",
    "scope-",
    "wf-q-",
    "wf-run-",
];
/// Kinds of keys that end in a word of r3's, and not in one of the user's: `turn/<id>/actions`.
const WORD_LAST: [&str; 3] = ["turn", "opt-choice", "ui-change"];

/// `key` with the ids and names in it as `*`: one line stands for every element like it, and the
/// user's data stays out.
pub fn general(key: &str) -> String {
    if matches!(key, "scope-all" | "scope-add-project") {
        return key.to_owned();
    }
    if let Some(kind) = DATA_AFTER.iter().find(|kind| key.starts_with(**kind)) {
        return format!("{kind}*");
    }
    if let Some((kind, rest)) = key.split_once('/') {
        return match rest.rsplit_once('/') {
            _ if matches!(kind, "panel" | "rail-page" | "nav-page") => key.to_owned(),
            Some((_, last)) if WORD_LAST.contains(&kind) => format!("{kind}/*/{last}"),
            _ => format!("{kind}/*"),
        };
    }
    let id_like = |part: &str| {
        part.len() >= 6 && part.bytes().any(|b| b.is_ascii_digit())
            || part.bytes().all(|b| b.is_ascii_digit())
    };
    let parts: Vec<&str> = key.split('-').collect();
    match parts.iter().position(|p| id_like(p)) {
        Some(0) => "*".to_owned(),
        Some(at) => format!("{}-*", parts[..at].join("-")),
        None => key.to_owned(),
    }
}

/// Keys, each with the ones inside it. What is there more than once, as in a list, is there once
/// with all that any of them has.
#[derive(Clone, Default)]
struct Tree(Vec<(String, Tree)>);

impl Tree {
    /// The branch for `key`. A new one goes at `at`, which moves past it.
    fn branch(&mut self, key: &str, at: &mut usize) -> &mut Tree {
        let place = match self.0.iter().position(|(known, _)| known == key) {
            Some(place) => place,
            None => {
                self.0.insert(*at, (key.to_owned(), Tree::default()));
                *at
            }
        };
        *at = (*at).max(place + 1);
        &mut self.0[place].1
    }

    fn add(&mut self, e: &El, at: &mut usize) {
        let Some(key) = e.key.as_deref() else {
            return e.all_children().for_each(|child| self.add(child, at));
        };
        if is_protected(key) {
            return;
        }
        let key = general(key);
        let inside = self.branch(&key, at);
        // A panel's parts are its own, and rules can't reach into them.
        if !key.starts_with("panel/") {
            let mut at = 0;
            e.all_children().for_each(|child| inside.add(child, &mut at));
        }
    }

    fn merge(&mut self, other: &Tree) {
        let mut at = 0;
        for (key, inside) in &other.0 {
            self.branch(key, &mut at).merge(inside);
        }
    }

    fn graft(&mut self, rows: &HashMap<String, Tree>) {
        for (key, inside) in &mut self.0 {
            inside.graft(rows);
            if let Some(rows) = rows.get(key) {
                inside.merge(rows);
            }
        }
    }

    fn parse(outline: &str) -> Tree {
        let mut all = Tree::default();
        let mut path: Vec<&str> = Vec::new();
        for line in outline.lines() {
            let key = line.trim_start();
            path.truncate(line.len() - key.len());
            path.push(key);
            let mut tree = &mut all;
            for key in &path {
                let mut end = tree.0.len();
                tree = tree.branch(key, &mut end);
            }
        }
        all
    }

    fn write(&self, depth: usize, out: &mut String) {
        for (key, inside) in &self.0 {
            out.extend(std::iter::repeat_n(' ', depth));
            out.push_str(key);
            out.push('\n');
            inside.write(depth + 1, out);
        }
    }

    fn outline(&self) -> String {
        let mut out = String::new();
        self.write(0, &mut out);
        out.truncate(out.trim_end().len());
        out
    }

    fn strip_protected(&mut self) {
        self.0.retain(|(key, _)| !is_protected(key));
        for (_, inside) in &mut self.0 {
            inside.strip_protected();
        }
    }
}

/// [`MAP`] with any newly protected subtrees stripped, mirroring [`Tree::add`].
pub fn active_map() -> String {
    let mut tree = Tree::parse(MAP);
    tree.strip_protected();
    tree.outline()
}

thread_local! {
    /// The rows of each virtual list, by the list's key. They are built after the window that
    /// [`outline`] sees, so they are noted on their own.
    static ROWS: RefCell<HashMap<String, Tree>> = RefCell::default();
    static NOTING: Cell<bool> = const { Cell::new(false) };
}

/// Whether to note the rows that are built next.
pub fn note_rows(on: bool) {
    NOTING.set(on);
}

/// Notes what a row of the virtual list `list` is made of.
pub fn note_row(list: &str, key: &str, row: &El) {
    if !NOTING.get() {
        return;
    }
    ROWS.with_borrow_mut(|rows| {
        let rows = rows.entry(general(list)).or_default();
        let mut at = rows.0.len();
        if row.key.as_deref() == Some(key) {
            rows.add(row, &mut at);
        } else {
            // The list knows the row by a key that it doesn't have itself.
            let mut inner = 0;
            let mut own = Tree::default();
            own.add(row, &mut inner);
            let key = general(key);
            match own.0.iter().any(|(k, _)| *k == key) {
                true => rows.merge(&own),
                false => rows.branch(&key, &mut at).merge(&own),
            }
        }
    });
}

/// `outline`, with the rows of its virtual lists in them.
pub fn with_rows(outline: &str) -> String {
    let mut tree = Tree::parse(outline);
    ROWS.with_borrow(|rows| tree.graft(rows));
    tree.outline()
}

/// Every keyed element in `root` and `layers`, a line each.
pub fn outline<'a>(root: &'a El, layers: impl IntoIterator<Item = &'a El>) -> String {
    let mut tree = Tree::default();
    for e in std::iter::once(root).chain(layers) {
        let mut end = tree.0.len();
        tree.add(e, &mut end);
    }
    tree.outline()
}

/// Several outlines as one.
#[cfg(test)]
pub fn merge<'a>(outlines: impl IntoIterator<Item = &'a str>) -> String {
    let mut all = Tree::default();
    outlines.into_iter().for_each(|outline| all.merge(&Tree::parse(outline)));
    all.outline()
}

/// Starts over with the rows.
#[cfg(test)]
pub fn forget_rows() {
    ROWS.with_borrow_mut(HashMap::clear);
}

/// The part of `outline` that isn't in `known` yet, with what it is inside of. Adds it to `known`.
pub fn news(outline: &str, known: &mut HashSet<String>) -> String {
    let mut out = String::new();
    let mut around: Vec<(usize, &str, bool)> = Vec::new();
    for line in outline.lines() {
        let key = line.trim_start();
        let depth = line.len() - key.len();
        while around.last().is_some_and(|(d, ..)| *d >= depth) {
            around.pop();
        }
        let new = known.insert(key.to_owned());
        around.push((depth, line, false));
        if new {
            for (_, line, written) in &mut around {
                if !std::mem::replace(written, true) {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{col, el, row, text};

    #[test]
    fn only_what_is_new_is_told_again() {
        let mut known = HashSet::new();
        let first = "rail\n a\n b\npage\n list\n  row/*";
        assert_eq!(news(first, &mut known), first);
        assert_eq!(news(first, &mut known), "");
        let later = "rail\n a\n b\npage\n bar\n list\n  row/*\n   badge\n end";
        assert_eq!(news(later, &mut known), "page\n bar\n list\n  row/*\n   badge\n end");
    }

    #[test]
    fn outlines_merge_where_they_agree() {
        let merged = merge(["a\n b\n  c\n d\ne", "a\n x\n b\n  y\n d\n  z", "f"]);
        assert_eq!(merged, "f\na\n x\n b\n  y\n  c\n d\n  z\ne");
    }

    #[test]
    fn ids_are_left_out() {
        for (key, shown) in [
            ("nav-rail", "nav-rail"),
            ("thread/0f3a-11", "thread/*"),
            ("turn/u-1/actions", "turn/*/actions"),
            ("panel/clock2", "panel/clock2"),
            ("usage-bar-20261223", "usage-bar-*"),
            ("toolbar-diff", "toolbar-diff"),
            ("col-3", "col-*"),
            ("pr-row/acme/secret-19", "pr-row/*"),
            ("jump-pr-acme/secret-19", "jump-pr-*"),
            ("jump-thread-1", "jump-*"),
            ("scope-acme", "scope-*"),
            ("scope-all", "scope-all"),
            ("file-code-view-src/secret.rs", "file-code-view-*"),
            ("path/src/secret", "path/*"),
            ("composer-cmd/3/secret", "composer-cmd/*"),
        ] {
            assert_eq!(general(key), shown);
        }
    }

    #[test]
    fn a_list_is_one_line_with_all_that_its_rows_have() {
        let list = col()
            .key("list")
            .child(row().key("thread/1"))
            .child(row().key("thread/2").child(text("Secret title").key("thread-title")))
            .child(row().key("thread/3").child(el().key("badge")))
            .child(row().child(el().key("foot")));
        assert_eq!(outline(&list, []), "list\n thread/*\n  badge\n  thread-title\n foot");
    }

    #[test]
    fn what_cant_be_changed_is_not_offered() {
        let root = col().key("a").child(el().key("settings").child(el().key("b")));
        assert_eq!(outline(&root, [&el().key("confirm-delete")]), "a");
    }
}
