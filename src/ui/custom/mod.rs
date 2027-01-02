#![forbid(unsafe_code)]

//! Applying the user's customizations to the interface r3 builds.
//!
//! Every view builds its elements as if there were no customizations. [`Look::dress`] then walks
//! the finished tree and changes the elements the rules name, so any keyed element can change
//! without the code that builds it knowing. Memoized parts are dressed as they are built
//! ([`memo`]), with the look's number in their version.

pub mod access;
pub mod card;
pub mod icons;
pub mod kit;
pub mod page;
pub mod panels;
pub mod pick;
pub mod place;
pub mod screen;
pub mod themes;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rune::{Color, El, col, el, row};
use rune_kit::Kit;

use crate::app::{AppState, WorkspaceTab};
use crate::custom::pattern::matches;
use crate::custom::protect::{
    is_protected, is_structural, key_aliases, matches_with_aliases, may_hold_protected,
};
use crate::ui::theme::CHAT_COLUMN_MAX_WIDTH;
use crate::custom::spec::{Align, Anchor, Direction, Len, Rule, ShadowKind, Style, UiSpec};

fn page_matches(rule_page: &str, active_page: &str) -> bool {
    rule_page == active_page || matches!((rule_page, active_page), ("hub" | "master", "hub" | "master"))
}

pub(crate) const KIT_SLOT_FLUSH_TEXTAREA: usize = 0;
pub(crate) const KIT_SLOT_CODE: usize = 1;
pub(crate) const KIT_SLOT_CHAT_COMPACT: usize = 2;
pub(crate) const KIT_SLOT_SOLID: usize = 3;
pub(crate) const KIT_SLOT_DIFF: usize = 4;
pub(crate) const KIT_SLOT_SWITCH: usize = 5;
pub(crate) const KIT_SLOT_FIELD: usize = 6;
pub(crate) const KIT_SLOT_META_BTN: usize = 7;
pub(crate) const KIT_SLOT_BROWSER_ADDR: usize = 8;
const DERIVED_KIT_SLOTS: usize = 9;

/// The document, ready to be applied.
pub struct Look {
    /// Different for every look, so a memo built under another one is built again.
    pub rev: u64,
    pub spec: UiSpec,
    rules: Vec<Ready>,
    /// The rules that name one key, by that key.
    exact: HashMap<String, Vec<usize>>,
    /// The rules that have to be tried on every element.
    loose: Vec<usize>,
    /// Whether any rule asks what an element is inside of.
    needs_path: bool,
    kits: RefCell<[Option<Rc<Kit>>; 2]>,
    derived_kits: RefCell<[[Option<Rc<Kit>>; 2]; DERIVED_KIT_SLOTS]>,
}

struct Ready {
    id: String,
    rule: Rule,
    /// Whether it changed anything yet.
    met: Cell<bool>,
}

fn next_rev() -> u64 {
    static REV: AtomicU64 = AtomicU64::new(1);
    REV.fetch_add(1, Ordering::Relaxed)
}

impl Look {
    pub fn plain() -> Look {
        Look { rev: 0, ..Look::new(UiSpec::default()) }
    }

    pub fn new(spec: UiSpec) -> Look {
        let rules: Vec<Ready> = spec
            .rules
            .iter()
            .map(|(id, rule)| Ready { id: id.clone(), rule: rule.clone(), met: Cell::new(false) })
            .collect();
        let mut exact: HashMap<String, Vec<usize>> = HashMap::new();
        let mut loose = Vec::new();
        for (i, ready) in rules.iter().enumerate() {
            match &ready.rule.target.key {
                Some(key) if !key.contains('*') => {
                    exact.entry(key.clone()).or_default().push(i);
                    for alias in key_aliases(key) {
                        let list = exact.entry(alias).or_default();
                        if !list.contains(&i) {
                            list.push(i);
                        }
                    }
                }
                _ => loose.push(i),
            }
        }
        Look {
            rev: next_rev(),
            needs_path: rules.iter().any(|r| r.rule.target.within.is_some()),
            rules,
            exact,
            loose,
            spec,
            kits: RefCell::new([None, None]),
            derived_kits: RefCell::new(std::array::from_fn(|_| [None, None])),
        }
    }

    pub fn has_rules(&self) -> bool {
        !self.rules.is_empty()
    }

    /// The rules that changed nothing so far, which usually means a mistyped key.
    pub fn unmet(&self) -> Vec<&str> {
        self.rules.iter().filter(|r| !r.met.get()).map(|r| r.id.as_str()).collect()
    }

    /// Hashes unmet rule IDs without allocating a temporary `Vec<&str>`.
    pub fn hash_unmet(&self, state: &mut impl std::hash::Hasher) {
        let mut count = 0usize;
        for r in &self.rules {
            if !r.met.get() {
                r.id.hash(state);
                count += 1;
            }
        }
        count.hash(state);
    }

    pub fn kit_rc(&self, dark: bool) -> Rc<Kit> {
        let mut kits = self.kits.borrow_mut();
        Rc::clone(kits[usize::from(dark)].get_or_insert_with(|| {
            let own = crate::ui::theme::t3_kit(dark);
            let k = kit::with_theme(own, self.spec.current_theme(), dark);
            Rc::new(match self.spec.layout.text_scale {
                Some(scale) => k.with_text_scale(scale),
                None => k,
            })
        }))
    }

    fn derived_kit_rc(&self, k: &Kit, slot: usize, build: impl FnOnce(&Kit) -> Kit) -> Rc<Kit> {
        let dark = crate::ui::theme::is_dark(k);
        let base = self.kit_rc(dark);
        if !std::ptr::eq(k, Rc::as_ptr(&base)) {
            return Rc::new(build(k));
        }
        let mut cache = self.derived_kits.borrow_mut();
        Rc::clone(cache[slot][usize::from(dark)].get_or_insert_with(|| Rc::new(build(&base))))
    }

    /// Collects the rules for an element, in the order they apply, reusing `scratch`.
    fn collect_rules_into(&self, e: &El, key: Option<&str>, scene: &Scene<'_>, scratch: &mut Vec<usize>) {
        scratch.clear();
        let exact = key.and_then(|k| self.exact.get(k));
        if exact.is_none() && self.loose.is_empty() {
            return;
        }
        if let Some(exact) = exact {
            scratch.extend_from_slice(exact);
        }
        scratch.extend_from_slice(&self.loose);
        scratch.retain(|i| self.rules[*i].fits(e, key, scene));
        scratch.sort_unstable();
    }

    /// Changes `e` and what is inside it. Returns whether a rule hides it.
    fn dress(
        &self,
        e: &mut El,
        key_override: Option<&str>,
        scene: &mut Scene<'_>,
        scratch: &mut Vec<usize>,
        words: &Style,
    ) -> bool {
        let mut style = Style::default();
        let path_push: Option<String> = {
            let key = key_override.or(e.key.as_deref());
            if key.is_some_and(is_protected) {
                return false;
            }
            self.collect_rules_into(e, key, scene, scratch);
            for &i in scratch.iter() {
                let ready = &self.rules[i];
                style.overlay(&ready.rule.set);
                if ready.rule.place.is_none() {
                    ready.met.set(true);
                }
            }
            if style.hide == Some(true)
                && !key.is_some_and(is_structural)
                && !holds_protected(e)
            {
                return true;
            }
            if self.needs_path {
                key.map(str::to_owned)
            } else {
                None
            }
        };

        let mut inherited = Cow::Borrowed(words);
        if style.has_text() {
            inherited.to_mut().overlay_words(&style);
        }
        set_words(e, &inherited, scene.k);
        set_box(e, &style, scene.k);

        let pushed_path = if let Some(key) = path_push {
            scene.path.push(key);
            true
        } else {
            false
        };
        let mut i = 0;
        let all = e.children.len();
        while i < e.children.len() {
            let hidden = if e.children[i].memo_children().is_some() {
                // Dressed when it was built; only its parent can take it out.
                self.hides(&e.children[i], e.children[i].key.as_deref(), scene, scratch)
            } else {
                self.dress(&mut e.children[i], None, scene, scratch, &inherited)
            };
            if hidden {
                e.children.remove(i);
            } else {
                i += 1;
            }
        }
        // A line between two things is for nothing once they are gone.
        let is_line = |e: &El| e.key.as_deref().is_some_and(|key| key.ends_with("-div"));
        if e.children.len() < all && e.children.iter().all(is_line) {
            e.children.clear();
        }
        if pushed_path {
            scene.path.pop();
        }
        false
    }

    fn hides(
        &self,
        e: &El,
        key: Option<&str>,
        scene: &Scene<'_>,
        scratch: &mut Vec<usize>,
    ) -> bool {
        if key.is_some_and(|k| is_protected(k) || is_structural(k)) {
            return false;
        }
        self.collect_rules_into(e, key, scene, scratch);
        scratch
            .iter()
            .filter_map(|&i| self.rules[i].rule.set.hide)
            .next_back()
            == Some(true)
            && !holds_protected(e)
    }

    /// Dresses one part of the window: `inside` are the keys around it.
    pub fn dress_part(&self, mut e: El, key: Option<&str>, inside: &[&str], k: &Kit) -> El {
        if !self.has_rules() {
            return e;
        }
        let page = PAGE.get();
        let mut scene =
            Scene { k, page, path: inside.iter().map(|s| (*s).to_owned()).collect() };
        // What a rule says about the words of a container reaches the parts built on their own.
        let mut words = Style::default();
        for around in inside {
            for i in self.exact.get(*around).into_iter().flatten() {
                let rule = &self.rules[*i].rule;
                if rule.set.has_text() && rule.target.only_key() {
                    words.overlay_words(&rule.set);
                }
            }
        }
        if key.or(e.key.as_deref()).is_some_and(is_protected) {
            return e;
        }
        let mut scratch = Vec::new();
        if self.dress(&mut e, key, &mut scene, &mut scratch, &words) {
            return el();
        }
        self.move_rules(&mut e, false);
        e
    }

    /// Moves elements named by rules: without opening memos when `!deep`, or anywhere in `root`.
    fn move_rules(&self, root: &mut El, deep: bool) {
        for ready in &self.rules {
            if let (Some(place), Some(key)) = (&ready.rule.place, &ready.rule.target.key)
                && (!deep || !key.contains('*'))
                && ready.rule.target.page.as_deref().is_none_or(|p| page_matches(p, PAGE.get()))
                && let Some(from) = find(root, key, deep)
                && let Some(to) = find(root, place.key(), deep)
            {
                ready.met.set(true);
                move_node(root, &from, &to, place);
            }
        }
    }

    /// The other moves, from anywhere in the window to anywhere else.
    pub fn move_across(&self, root: &mut El) {
        self.move_rules(root, true);
    }
}

struct Scene<'a> {
    k: &'a Kit,
    page: &'static str,
    path: Vec<String>,
}

impl Ready {
    fn fits(&self, e: &El, key: Option<&str>, scene: &Scene<'_>) -> bool {
        let t = &self.rule.target;
        let covers = |pattern: &Option<String>, value: Option<&str>| {
            pattern.as_deref().is_none_or(|p| value.is_some_and(|v| matches(p, v)))
        };
        let covers_key = |pattern: &Option<String>, value: Option<&str>| {
            pattern.as_deref().is_none_or(|p| value.is_some_and(|v| matches_with_aliases(p, v)))
        };
        covers_key(&t.key, key)
            && covers(&t.role, Some(e.role.name().unwrap_or("group")))
            && t.page.as_deref().is_none_or(|p| page_matches(p, scene.page))
            && covers(&t.text, words_in(e))
            && t.within
                .as_deref()
                .is_none_or(|p| scene.path.iter().any(|around| matches_with_aliases(p, around)))
    }
}

/// Whether anything in `e` asks the user for something, or may once it is built.
pub fn holds_protected(e: &El) -> bool {
    e.key.as_deref().is_some_and(|key| is_protected(key) || may_hold_protected(key))
        || e.all_children().any(holds_protected)
}

/// What a text says. A field holds its words elsewhere, and they are the user's.
fn words_in(e: &El) -> Option<&str> {
    e.text.as_ref().filter(|_| is_text(e)).map(|t| t.content_str())
}

fn is_text(e: &El) -> bool {
    e.role.name() == Some("text")
}

fn with(e: &mut El, f: impl FnOnce(El) -> El) {
    let taken = std::mem::replace(e, el());
    *e = f(taken);
}

fn set_words(e: &mut El, words: &Style, k: &Kit) {
    if !words.has_text() {
        return;
    }
    if let Some(color) = &words.color {
        e.set_color(color.resolve(k));
    }
    let Some(spec) = &e.text else { return };
    let mut font = spec.style;
    if words.uppercase == Some(true)
        && let Some(upper) = words_in(e).map(str::to_uppercase)
    {
        e.set_content(upper);
    }
    let scale = words.size.map(|size| size / font.size.max(1.0)).or(words.scale);
    if let Some(scale) = scale {
        // Lines keep their share of the size they had.
        font.line_height *= scale;
        font.size *= scale;
    }
    if let Some(line_height) = words.line_height {
        font.line_height = line_height;
    }
    if let Some(weight) = words.weight {
        font.weight = weight;
    }
    if let Some(tracking) = words.tracking {
        font.tracking = tracking;
    }
    if let Some(family) = &words.font {
        font.family = kit::family(family);
    }
    e.set_font(font);
}

fn set_box(e: &mut El, st: &Style, k: &Kit) {
    if *st == Style::default() {
        return;
    }
    if let Some(words) = &st.text {
        set_first_text(e, words);
    }
    if let Some(icon) = st.icon.as_deref().and_then(icons::icon_named) {
        set_first_icon(e, icon);
    }
    if let Some(fill) = &st.fill {
        e.set_fill(fill.resolve(k));
    }
    if let Some(hover) = &st.hover {
        let color = hover.resolve(k);
        with(e, |e| e.hover_fill(color));
    }
    if st.border.is_some() || st.border_width.is_some() {
        let width = st.border_width.unwrap_or_else(|| match e.vis.border_width() {
            0.0 => 1.0,
            width => width,
        });
        let color = st.border.as_ref().map_or_else(
            || match e.vis.border() {
                Color { a: 0.0, .. } => k.c.border_base,
                color => color,
            },
            |b| b.resolve(k),
        );
        e.set_border(width, color);
    }
    if let Some(r) = st.radius {
        e.set_radius(r);
        if e.vis.cold.clip_radius.is_some() {
            e.vis.cold_mut().clip_radius = Some(r);
        }
    }
    // What is around a decision would fade it too, and a few of those at once hide it.
    if let Some(opacity) = st.opacity
        && !holds_protected(e)
    {
        e.set_opacity(opacity);
    }
    match st.shadow {
        None => {}
        Some(ShadowKind::None) => e.vis.cold_mut().shadows.clear(),
        Some(ShadowKind::Soft) => {
            e.vis.cold_mut().shadows.clear();
            with(e, |e| e.drop_shadow(0.0, 4.0, 14.0, Color::BLACK.alpha(0.18)));
        }
        Some(ShadowKind::Strong) => {
            e.vis.cold_mut().shadows.clear();
            with(e, |e| e.drop_shadow(0.0, 10.0, 32.0, Color::BLACK.alpha(0.42)));
        }
    }
    type Set = fn(&mut El, f32) -> &mut El;
    type Fill = fn(&mut El) -> &mut El;
    let sizes: [(Option<f32>, Set); 11] = [
        (st.pad, El::set_padding),
        (st.px, El::set_px),
        (st.py, El::set_py),
        (st.mt, El::set_mt),
        (st.mr, El::set_mr),
        (st.mb, El::set_mb),
        (st.ml, El::set_ml),
        (st.gap, El::set_gap),
        (st.min_w, El::set_min_w),
        (st.min_h, El::set_min_h),
        (st.grow, El::set_grow),
    ];
    for (value, set) in sizes {
        if let Some(value) = value {
            set(e, value);
        }
    }
    // An element that holds a decision keeps the room it needs.
    let tight = |len: Len| matches!(len, Len::Points(n) if n < 120.0);
    let lens: [(Option<Len>, Set, Fill); 4] = [
        (st.w, El::set_w, El::set_w_full),
        (st.h, El::set_h, El::set_h_full),
        (st.max_w, El::set_max_w, El::set_max_w_full),
        (st.max_h, El::set_max_h, El::set_max_h_full),
    ];
    for (len, points, full) in lens {
        match len {
            None => {}
            Some(len) if tight(len) && holds_protected(e) => {}
            Some(Len::Points(n)) => {
                points(e, n);
            }
            Some(Len::Full) => {
                full(e);
            }
        }
    }
    match st.align {
        None => {}
        Some(Align::Start) => _ = e.set_items_start(),
        Some(Align::Center | Align::Between) => _ = e.set_items_center(),
        Some(Align::End) => _ = e.set_items_end(),
        Some(Align::Stretch) => _ = e.set_items_stretch(),
    }
    match st.justify {
        None => {}
        Some(Align::Start | Align::Stretch) => _ = e.set_justify_start(),
        Some(Align::Center) => _ = e.set_justify_center(),
        Some(Align::End) => _ = e.set_justify_end(),
        Some(Align::Between) => _ = e.set_justify_between(),
    }
    if let Some(direction) = st.direction {
        let like = if direction == Direction::Row { row() } else { col() };
        e.style.set_flex_direction(like.style.flex_direction());
    }
}

/// Changes the words of `e`, or of the first text in it.
fn set_first_text(e: &mut El, words: &str) -> bool {
    if e.key.as_deref().is_some_and(is_protected) {
        return false;
    }
    if is_text(e) && e.text.is_some() {
        e.set_content(words.to_owned());
        return true;
    }
    e.children.iter_mut().any(|child| set_first_text(child, words))
}

fn set_first_icon(e: &mut El, icon: &'static rune::Icon) -> bool {
    if e.key.as_deref().is_some_and(is_protected) {
        return false;
    }
    if let Some(cold) = e.vis.cold.get_mut_if_some()
        && let Some((source, _)) = &mut cold.icon
    {
        *source = icon.into();
        return true;
    }
    e.children.iter_mut().any(|child| set_first_icon(child, icon))
}

/// Where the first element `pattern` covers is, as an index at each level. `deep` also looks in
/// memoized parts, whose children come before an element's own. What asks the user for something
/// is never found, whatever the pattern.
pub fn find(root: &El, pattern: &str, deep: bool) -> Option<Vec<usize>> {
    fn search(e: &El, pattern: &str, deep: bool, path: &mut Vec<usize>) -> bool {
        if e.key.as_deref().is_some_and(is_protected) {
            return false;
        }
        if e.key.as_deref().is_some_and(|key| matches_with_aliases(pattern, key)) {
            return true;
        }
        if !deep && e.memo_children().is_some() {
            return false;
        }
        for (i, child) in e.all_children().enumerate() {
            path.push(i);
            if search(child, pattern, deep, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    search(root, pattern, deep, &mut path).then_some(path)
}

/// The element at `path`, taking the memoized parts on the way into `root`'s own tree.
pub fn node_at<'a>(root: &'a mut El, path: &[usize]) -> Option<&'a mut El> {
    let mut e = root;
    for i in path {
        if e.memo_children().is_some() {
            e.expand_memo();
        }
        e = e.children.get_mut(*i)?;
    }
    if e.memo_children().is_some() {
        e.expand_memo();
    }
    Some(e)
}

/// Where in the tree something goes: its parent, and its index there.
pub fn slot_at(root: &mut El, target: &[usize], place: &Anchor) -> Option<(Vec<usize>, usize)> {
    match place {
        Anchor::First(_) => Some((target.to_vec(), 0)),
        Anchor::Last(_) => {
            let count = node_at(root, target)?.children.len();
            Some((target.to_vec(), count))
        }
        Anchor::Before(_) | Anchor::After(_) => {
            let (last, parent) = target.split_last()?;
            Some((parent.to_vec(), last + usize::from(matches!(place, Anchor::After(_)))))
        }
    }
}

fn move_node(root: &mut El, from: &[usize], to: &[usize], place: &Anchor) {
    if to.starts_with(from) || from.is_empty() {
        return;
    }
    let Some((mut parent, mut index)) = slot_at(root, to, place) else { return };
    let (source_index, source_parent) = (from[from.len() - 1], &from[..from.len() - 1]);
    if parent == source_parent && (index == source_index || index == source_index + 1) {
        return;
    }
    let Some(holder) = node_at(root, source_parent) else { return };
    // What asks the user for something stays where r3 has it, and so does what holds it.
    if holder.children.get(source_index).is_none_or(holds_protected) {
        return;
    }
    let moved = holder.children.remove(source_index);
    // Taking it out shifts what came after it in the same parent.
    if parent == source_parent {
        index -= usize::from(index > source_index);
    } else if parent.len() > source_parent.len()
        && parent.starts_with(source_parent)
        && parent[source_parent.len()] > source_index
    {
        parent[source_parent.len()] -= 1;
    }
    if let Some(target) = node_at(root, &parent) {
        let index = index.min(target.children.len());
        target.children.insert(index, moved);
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<(Rc<Look>, Rc<Kit>)>> = const { RefCell::new(None) };
    /// Goes into every memo's version: the look, and how the cards about it stand.
    static REV: Cell<u64> = const { Cell::new(0) };
    static PAGE: Cell<&'static str> = const { Cell::new("threads") };
    static CHAT_W: Cell<f32> = const { Cell::new(CHAT_COLUMN_MAX_WIDTH) };
}

/// The most room messages and the composer take.
pub fn chat_column_w() -> f32 {
    CHAT_W.get()
}

pub fn page_name(s: &AppState) -> &'static str {
    match s.active_tab {
        WorkspaceTab::Master => "master",
        WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => "threads",
        WorkspaceTab::PullRequests => "pull-requests",
        WorkspaceTab::Automations => "automations",
        WorkspaceTab::Usage => "usage",
        WorkspaceTab::Panel => "panel",
    }
}

/// Starts building a window: returns the kit to build it with, and has [`memo`] use `s`'s look.
pub fn begin(s: &AppState, dark: bool) -> Rc<Kit> {
    s.custom.panels.begin_drawing();
    set_up(s, dark)
}

fn set_up(s: &AppState, dark: bool) -> Rc<Kit> {
    let look = Rc::clone(&s.custom.look);
    let kit = look.kit_rc(dark);
    PAGE.set(page_name(s));
    CHAT_W.set(match look.spec.layout.chat_width {
        None => CHAT_COLUMN_MAX_WIDTH,
        Some(Len::Points(w)) => w,
        Some(Len::Full) => 8000.0,
    });
    REV.set(look.rev ^ s.custom.cards_version().rotate_left(17));
    ACTIVE.with_borrow_mut(|active| {
        *active = look.has_rules().then(|| (look, Rc::clone(&kit)));
    });
    kit
}

/// [`begin`] for a thread in a window of its own, whatever page the main window is on.
pub fn begin_popout(s: &AppState, dark: bool) -> Rc<Kit> {
    let kit = set_up(s, dark);
    PAGE.set("threads");
    kit
}

fn has_active_rules() -> bool {
    ACTIVE.with_borrow(|active| active.as_ref().is_some_and(|(look, _)| look.has_rules()))
}

fn active() -> Option<(Rc<Look>, Rc<Kit>)> {
    ACTIVE.with_borrow(|active| {
        active.as_ref().filter(|(look, _)| look.has_rules()).cloned()
    })
}

/// Returns the active frame's `Rc<Kit>` when `k` points to it, avoiding per-frame `Kit` clones.
pub(crate) fn base_kit_rc(k: &Kit) -> Rc<Kit> {
    ACTIVE.with_borrow(|active| {
        if let Some((_, kit)) = active.as_ref()
            && std::ptr::eq(k, Rc::as_ptr(kit))
        {
            return Rc::clone(kit);
        }
        Rc::new(k.clone())
    })
}

/// Returns a cached derived `Rc<Kit>` stored on the active `Look` when `k` matches the active
/// frame's kit, falling back to `build(k)` for standalone test kits.
pub(crate) fn derived_kit_rc(k: &Kit, slot: usize, build: impl FnOnce(&Kit) -> Kit) -> Rc<Kit> {
    ACTIVE.with_borrow(|active| {
        if let Some((look, _)) = active.as_ref() {
            return look.derived_kit_rc(k, slot, build);
        }
        Rc::new(build(k))
    })
}

/// The keys around a memoized part. It is built before the elements it goes in, so it can't see
/// them by itself.
fn surroundings(id: &str) -> &'static [&'static str] {
    match id.split_once('/').map_or(id, |(kind, _)| kind) {
        "nav-rail" => &["rail-shell", "rail-row"],
        "quota-bar" => &["rail-shell"],
        "nav-bar" => &["rail-shell", "rail-row", "rail-content", "split", "toolbar"],
        "toolbar-history" | "toolbar-leading" | "toolbar-trailing" => {
            &["rail-content", "split", "toolbar"]
        }
        "sidebar-shell" => &["rail-content", "split"],
        "thread" | "search-result" | "group-row" | "group-member" | "pinned-section-header"
        | "pinned-active-divider" => {
            &["rail-content", "split", "sidebar-shell", "sidebar-mode-lab", "sidebar-mode-boring"]
        }
        "timeline-content" | "timeline-minimap" => {
            &["rail-content", "split", "workspace-main", "chat-main-column"]
        }
        "turn" | "work-section" | "md" | "codeblock" | "timeline-orphan-lead"
        | "load-earlier-wrap" => &[
            "rail-content",
            "split",
            "workspace-main",
            "chat-main-column",
            "timeline-content",
        ],
        "thread-workspace-card" => &[
            "rail-content",
            "split",
            "workspace-main",
            "chat-workspace",
            "chat-main-column",
            "timeline-stage",
            "thread-workspace-card-popover",
        ],
        "composer-action-bar" => &[
            "rail-content",
            "split",
            "workspace-main",
            "chat-workspace",
            "chat-main-column",
            "composer-shell",
            "composer-card",
        ],
        "rp-tab-strip" => &[
            "rail-content",
            "split",
            "right-panel-frame",
            "right-panel-card",
            "right-panel-root",
            "rp-tabbar",
        ],
        "usage-hero-left" | "usage-totals" | "usage-shares" | "usage-breakdown-table" => &[
            "rail-content",
            "split",
            "usage-workspace",
            "usage-area",
            "usage-scroll",
        ],
        _ => &["rail-content", "split"],
    }
}

/// [`rune::memo`] for parts that can be customized.
#[track_caller]
pub fn memo<'a>(
    id: impl Into<Cow<'a, str>>,
    version: impl Hash,
    build: impl FnOnce() -> El,
) -> El {
    let id = id.into();
    let version = (version, REV.get(), PAGE.get());
    if !has_active_rules() {
        return rune::memo(id, version, build);
    }
    // Look up `ACTIVE` only on memo cache miss so memo hits clone neither `Kit` nor `id`.
    let id_ref: &str = id.as_ref();
    rune::memo(id_ref, version, || {
        let el = build();
        match active() {
            Some((look, kit)) => look.dress_part(el, Some(id_ref), surroundings(id_ref), &kit),
            None => el,
        }
    })
}

/// A row of the virtual list `list`, which is built after and apart from the elements around it.
pub fn list_row(list: &str, key: &str, row: El) -> El {
    screen::note_row(list, key, &row);
    let Some((look, kit)) = active() else { return row };
    let inside = surroundings(key);
    if row.memo_children().is_some() {
        // Dressed when it was built, so all that is left is to take it out.
        let path = if look.needs_path {
            inside.iter().map(|s| (*s).to_owned()).collect()
        } else {
            Vec::new()
        };
        let scene = Scene { k: &kit, page: PAGE.get(), path };
        let mut scratch = Vec::new();
        return if look.hides(&row, Some(key), &scene, &mut scratch) { el() } else { row };
    }
    // Some rows only put room around the part the key is for.
    let wraps = row.children.iter().any(|e| e.key.as_deref() == Some(key));
    look.dress_part(row, (!wraps).then_some(key), inside, &kit)
}

/// Applies the look to a finished window: its shell, and what floats over it.
pub fn finish(s: &AppState, mut shell: El, layers: &mut [El], k: &Kit) -> El {
    let look = &s.custom.look;
    if !look.spec.panels.is_empty() {
        place::anchored(s, &mut shell, k);
    }
    if look.has_rules() {
        shell = look.dress_part(shell, None, &[], k);
        for layer in layers.iter_mut() {
            with(layer, |layer| look.dress_part(layer, None, &[], k));
        }
        look.move_across(&mut shell);
    }
    place::clamp_floating(layers);
    note_screen(s, &shell, layers);
    shell
}

/// Keeps a list of what is on screen for the agent: each page once, and then again while the user
/// is asking for a change.
fn note_screen(s: &AppState, shell: &El, layers: &[El]) {
    const EVERY: Duration = Duration::from_secs(1);
    let custom = &s.custom;
    let page = page_name(s);
    let asking = s.selected_thread.as_deref().is_some_and(|t| custom.is_linked(t))
        || s.master_thread_id().is_some_and(|t| custom.is_linked(t))
        || s.composer.text.starts_with("/ui")
        || s.master.input.text.trim_start().starts_with("/ui")
        || custom.picking
        || !custom.ask.text.is_empty()
        || custom.pending_ask.is_some();
    let known = custom.outlines.borrow().contains_key(page);
    let recent = custom.outline_at.get().is_some_and(|at| at.elapsed() < EVERY);
    let now = !known || asking && !recent;
    screen::note_rows(now);
    if !now {
        return;
    }
    custom.outline_at.set(Some(Instant::now()));
    custom.outlines.borrow_mut().insert(page, screen::outline(shell, layers));
}

#[cfg(test)]
mod tests;
