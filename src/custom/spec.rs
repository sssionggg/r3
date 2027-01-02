#![forbid(unsafe_code)]

//! What a customization can say: themes ([`super::theme`]), a few layout switches, rules over the
//! elements on screen, where panels go, and extra shortcuts. An agent writes it as JSON, so every
//! error names the exact field and what would have been accepted.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::color::Paint;
use super::protect;
use super::theme::{Theme, UNNAMED, clean_name};

/// The narrowest, usual and widest that the thread list and the right panel are.
pub const SIDEBAR_W: [f32; 3] = [200.0, 272.0, 420.0];
pub const RIGHT_PANEL_W: [f32; 3] = [340.0, 560.0, 2400.0];
pub const MAX_RULES: usize = 200;
pub const MAX_PANELS: usize = 24;
pub const MAX_PANEL_BYTES: usize = 96 * 1024;

/// Everything the user has changed about r3's looks, as one document.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSpec {
    /// The name of the theme in use, unless that is r3's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// The themes the user had made, by name. Only the one in use shows.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub themes: BTreeMap<String, Theme>,
    #[serde(skip_serializing_if = "is_default")]
    pub layout: Layout,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<String, Rule>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub panels: BTreeMap<String, Panel>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, String>,
}

pub(super) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl<'de> Deserialize<'de> for UiSpec {
    /// Reads one as it was saved, also by an r3 whose documents were different.
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<UiSpec, D::Error> {
        let mut map = Map::deserialize(from)?;
        move_sizes(&mut map);
        let mut errors = Vec::new();
        let spec = read_spec(Value::Object(map), &mut errors);
        if errors.is_empty() {
            Ok(spec)
        } else {
            Err(serde::de::Error::custom(errors.join("; ")))
        }
    }
}

/// The document with the source of its panels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiDoc {
    pub spec: UiSpec,
    pub sources: BTreeMap<String, String>,
}

impl UiDoc {
    pub fn is_empty(&self) -> bool {
        *self == UiDoc::default()
    }

    /// Whether r3 looks as it ships with it. There can still be themes to pick.
    pub fn is_plain(&self) -> bool {
        let UiDoc { spec, sources } = self;
        spec.theme.is_none()
            && spec.layout == Layout::default()
            && spec.rules.is_empty()
            && spec.panels.is_empty()
            && spec.shortcuts.is_empty()
            && sources.is_empty()
    }

    /// r3 as it ships, with the themes of this one.
    pub fn plain(&self) -> UiDoc {
        let spec = UiSpec { themes: self.spec.themes.clone(), ..UiSpec::default() };
        UiDoc { spec, sources: BTreeMap::new() }
    }

    /// Everything about the document that r3 won't do, one message each.
    pub fn check(&self, errors: &mut Vec<String>) {
        self.spec.check(errors);
        for (id, source) in &self.sources {
            if !is_valid_id(id) && !self.spec.panels.contains_key(id) {
                errors.push(format!("panel \"{id}\": a panel's name is letters, digits, - and _"));
            } else if !self.spec.panels.contains_key(id) {
                errors.push(format!(
                    "there is source for panel \"{id}\", but panels.{id} doesn't say where it goes"
                ));
            }
            if source.len() > MAX_PANEL_BYTES {
                errors.push(format!(
                    "panel \"{id}\" is {} KB; the most is {} KB",
                    source.len() / 1024,
                    MAX_PANEL_BYTES / 1024
                ));
            }
        }
        for id in self.spec.panels.keys().filter(|id| !self.sources.contains_key(*id)) {
            errors.push(format!(
                "panel \"{id}\" has no source; add a fenced block that starts ```r3-panel {id}"
            ));
        }
    }

    /// Returns `Ok(())` when the document satisfies every validation and protection check.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        self.check(&mut errors);
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    /// Lets go of what is of no use without something that is gone: the source of a panel that
    /// isn't placed, and the shortcuts to its page.
    pub fn tidy(&mut self) {
        let UiDoc { spec, sources } = self;
        sources.retain(|id, _| spec.panels.contains_key(id));
        let UiSpec { panels, shortcuts, .. } = spec;
        shortcuts.retain(|_, command| page_of(command).is_none_or(|id| panels.contains_key(id)));
    }
}

/// The panel whose page `command` opens, if it opens one.
fn page_of(command: &str) -> Option<&str> {
    command.strip_prefix("page:").filter(|id| !BUILTIN_PAGES.contains(id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RailSide {
    Left,
    Right,
    Hidden,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Layout {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_width: Option<Len>,
    /// How wide the two panes start out. The user can drag them from there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_panel_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<RailSide>,
    /// How large text is, and how large everything is. These are about the user's eyes, so they
    /// aren't part of a theme.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

/// A size in points, or `"full"` for all the room there is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum Len {
    Points(f32),
    Full,
}

impl TryFrom<Value> for Len {
    type Error = String;

    fn try_from(v: Value) -> Result<Self, String> {
        match &v {
            Value::Number(n) => {
                let n = n.as_f64().unwrap_or(0.0) as f32;
                if (0.0..=4000.0).contains(&n) {
                    Ok(Len::Points(n))
                } else {
                    Err(format!("size {n} must be between 0 and 4000 points"))
                }
            }
            Value::String(s) if s == "full" || s == "100%" => Ok(Len::Full),
            other => Err(format!("size must be a number of points or \"full\", not {other}")),
        }
    }
}

impl From<Len> for Value {
    fn from(len: Len) -> Value {
        match len {
            Len::Points(n) => number(n),
            Len::Full => Value::from("full"),
        }
    }
}

/// `n` as JSON, without the digits an `f32` picks up on its way to an `f64`.
fn number(n: f32) -> Value {
    if n.fract() == 0.0 {
        Value::from(n as i64)
    } else {
        n.to_string().parse::<f64>().map_or(Value::Null, Value::from)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Rule {
    #[serde(rename = "match")]
    pub target: Target,
    #[serde(default, skip_serializing_if = "is_default")]
    pub set: Style,
    #[serde(default, rename = "move", skip_serializing_if = "Option::is_none")]
    pub place: Option<Anchor>,
}

/// Which elements a rule is about. Written as a key pattern alone, or as an object.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub struct Target {
    pub key: Option<String>,
    pub within: Option<String>,
    pub text: Option<String>,
    pub role: Option<String>,
    pub page: Option<String>,
}

impl Target {
    /// Whether the key alone decides.
    pub fn only_key(&self) -> bool {
        self.within.is_none() && self.text.is_none() && self.role.is_none() && self.page.is_none()
    }
}

const TARGET_FIELDS: &str = "key, within, text, role, page";
const BUILTIN_PAGES: [&str; 6] = ["hub", "master", "threads", "pull-requests", "automations", "usage"];
pub const PAGES: [&str; 7] =
    ["hub", "master", "threads", "pull-requests", "automations", "usage", "panel"];

impl TryFrom<Value> for Target {
    type Error = String;

    fn try_from(v: Value) -> Result<Self, String> {
        let mut t = Target::default();
        match v {
            Value::String(key) => t.key = Some(key),
            Value::Object(map) => {
                for (name, value) in map {
                    let Value::String(value) = value else {
                        return Err(format!("match.{name} must be a string"));
                    };
                    let slot = match name.as_str() {
                        "key" => &mut t.key,
                        "within" => &mut t.within,
                        "text" => &mut t.text,
                        "role" => &mut t.role,
                        "page" => &mut t.page,
                        _ => {
                            return Err(format!(
                                "match has no field \"{name}\" (it has {TARGET_FIELDS})"
                            ));
                        }
                    };
                    *slot = Some(value);
                }
            }
            other => return Err(format!("match must be a key or an object, not {other}")),
        }
        if t.key.is_none() && t.text.is_none() && t.role.is_none() {
            return Err("match needs a key, a text or a role".to_owned());
        }
        Ok(t)
    }
}

impl From<Target> for Value {
    fn from(t: Target) -> Value {
        if let (Some(key), None, None, None, None) = (&t.key, &t.within, &t.text, &t.role, &t.page)
        {
            return Value::from(key.as_str());
        }
        let fields = [
            ("key", t.key),
            ("within", t.within),
            ("text", t.text),
            ("role", t.role),
            ("page", t.page),
        ];
        Value::Object(
            fields
                .into_iter()
                .filter_map(|(name, value)| Some((name.to_owned(), Value::from(value?))))
                .collect(),
        )
    }
}

/// A place beside or inside another element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum Anchor {
    Before(String),
    After(String),
    First(String),
    Last(String),
}

const ANCHOR_HELP: &str =
    "one of {\"before\": key}, {\"after\": key}, {\"first\": key} or {\"last\": key}";

impl Anchor {
    pub fn key(&self) -> &str {
        let (Anchor::Before(k) | Anchor::After(k) | Anchor::First(k) | Anchor::Last(k)) = self;
        k
    }

    fn parse(map: &Map<String, Value>) -> Option<Anchor> {
        let (name, value) = map.iter().next().filter(|_| map.len() == 1)?;
        let key = value.as_str()?.to_owned();
        match name.as_str() {
            "before" => Some(Anchor::Before(key)),
            "after" => Some(Anchor::After(key)),
            "first" => Some(Anchor::First(key)),
            "last" => Some(Anchor::Last(key)),
            _ => None,
        }
    }
}

impl TryFrom<Value> for Anchor {
    type Error = String;

    fn try_from(v: Value) -> Result<Self, String> {
        v.as_object()
            .and_then(Anchor::parse)
            .ok_or_else(|| format!("a place must be {ANCHOR_HELP}, not {v}"))
    }
}

impl From<Anchor> for Value {
    fn from(a: Anchor) -> Value {
        let (name, key) = match a {
            Anchor::Before(k) => ("before", k),
            Anchor::After(k) => ("after", k),
            Anchor::First(k) => ("first", k),
            Anchor::Last(k) => ("last", k),
        };
        Value::Object(Map::from_iter([(name.to_owned(), Value::from(key))]))
    }
}

/// Where a panel shows: one of r3's own slots, or beside any element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum Place {
    Slot(Slot),
    At(Anchor),
    Replace(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Page,
    Toolbar,
    StatusBar,
    HubBand,
    SidebarTop,
    SidebarBottom,
    DockLeft,
    DockRight,
    AboveComposer,
    Rail,
    FloatTopRight,
    FloatBottomRight,
    FloatBottomLeft,
}

impl Slot {
    pub const ALL: [(&'static str, Slot, &'static str); 13] = [
        ("page", Slot::Page, "a page of its own, with a tile in the rail"),
        ("toolbar", Slot::Toolbar, "the top bar, before the Commands button (one line, 28 high)"),
        ("statusbar", Slot::StatusBar, "a strip along the bottom of the window (one line, 26 high)"),
        ("hub-band", Slot::HubBand, "a full-width band at the top of Hub, above the stream"),
        ("sidebar-top", Slot::SidebarTop, "above the thread list"),
        ("sidebar-bottom", Slot::SidebarBottom, "below the thread list"),
        ("dock-left", Slot::DockLeft, "a full-height column left of the page"),
        ("dock-right", Slot::DockRight, "a full-height column at the right edge"),
        ("above-composer", Slot::AboveComposer, "between the timeline and the message field"),
        ("rail", Slot::Rail, "the icon rail, above the server button (52 wide)"),
        ("float-top-right", Slot::FloatTopRight, "a card floating over the page"),
        ("float-bottom-right", Slot::FloatBottomRight, "a card floating over the page"),
        ("float-bottom-left", Slot::FloatBottomLeft, "a card floating over the page"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, slot, _)| *slot == self).map_or("page", |(name, ..)| name)
    }
}

impl TryFrom<Value> for Place {
    type Error = String;

    fn try_from(v: Value) -> Result<Self, String> {
        if let Value::String(name) = &v {
            return Slot::ALL
                .iter()
                .find(|(n, ..)| n == name)
                .map(|(_, slot, _)| Place::Slot(*slot))
                .ok_or_else(|| {
                    let names: Vec<&str> = Slot::ALL.iter().map(|(n, ..)| *n).collect();
                    format!("no place is called \"{name}\" (there are {})", names.join(", "))
                });
        }
        if let Some(map) = v.as_object() {
            if let Some(anchor) = Anchor::parse(map) {
                return Ok(Place::At(anchor));
            }
            if map.len() == 1
                && let Some(key) = map.get("replace").and_then(Value::as_str)
            {
                return Ok(Place::Replace(key.to_owned()));
            }
        }
        Err(format!("a panel's place must be a slot name, {{\"replace\": key}}, or {ANCHOR_HELP}"))
    }
}

impl From<Place> for Value {
    fn from(p: Place) -> Value {
        match p {
            Place::Slot(slot) => Value::from(slot.name()),
            Place::At(anchor) => anchor.into(),
            Place::Replace(key) => {
                Value::Object(Map::from_iter([("replace".to_owned(), Value::from(key))]))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Panel {
    pub place: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
}

impl Panel {
    pub fn title<'a>(&'a self, id: &'a str) -> &'a str {
        self.title.as_deref().unwrap_or(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShadowKind {
    None,
    Soft,
    Strong,
}

macro_rules! style_field_name {
    ($name:ident) => {
        stringify!($name)
    };
    ($name:ident, $json:literal) => {
        $json
    };
}

macro_rules! style {
    ($($(#[$doc:meta])* $name:ident $(as $json:literal)?: $ty:ty,)*) => {
        /// What a rule changes about an element. Each is optional; the rest stays as r3 made it.
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields, rename_all = "camelCase")]
        pub struct Style {
            $($(#[$doc])* #[serde(skip_serializing_if = "Option::is_none")] pub $name: Option<$ty>,)*
        }

        impl Style {
            /// Takes what `over` sets, over what is here.
            pub fn overlay(&mut self, over: &Style) {
                $(if over.$name.is_some() { self.$name.clone_from(&over.$name); })*
            }
        }

        /// The fields of [`Style`], for the guide and for error messages.
        pub fn style_fields() -> &'static [&'static str] {
            &[$(style_field_name!($name $(, $json)?),)*]
        }
    };
}

style! {
    hide: bool,
    text: String,
    icon: String,
    fill: Paint,
    hover: Paint,
    color: Paint,
    border: Paint,
    border_width as "borderWidth": f32,
    radius: f32,
    opacity: f32,
    shadow: ShadowKind,
    pad: f32,
    px: f32,
    py: f32,
    mt: f32,
    mr: f32,
    mb: f32,
    ml: f32,
    gap: f32,
    w: Len,
    h: Len,
    min_w as "minW": f32,
    max_w as "maxW": Len,
    min_h as "minH": f32,
    max_h as "maxH": Len,
    grow: f32,
    align: Align,
    justify: Align,
    direction: Direction,
    size: f32,
    scale: f32,
    weight: f32,
    line_height as "lineHeight": f32,
    tracking: f32,
    font: String,
    uppercase: bool,
}

macro_rules! impl_text_style {
    ($($field:ident),+ $(,)?) => {
        impl Style {
            /// Whether any of it is about words, which on a container reaches all the text inside.
            pub fn has_text(&self) -> bool {
                $(self.$field.is_some())||+
            }

            /// Takes the word-related fields that `over` sets, over what is here.
            pub fn overlay_words(&mut self, over: &Style) {
                $(if over.$field.is_some() { self.$field.clone_from(&over.$field); })+
            }
        }
    };
}

impl_text_style!(color, size, scale, weight, line_height, tracking, font, uppercase);

impl Style {
    fn check(&self, at: &str, errors: &mut Vec<String>) {
        let ranges = [
            ("borderWidth", self.border_width, 0.0, 12.0),
            ("radius", self.radius, 0.0, 200.0),
            ("opacity", self.opacity, 0.0, 1.0),
            ("pad", self.pad, 0.0, 200.0),
            ("px", self.px, 0.0, 200.0),
            ("py", self.py, 0.0, 200.0),
            ("mt", self.mt, -100.0, 400.0),
            ("mr", self.mr, -100.0, 400.0),
            ("mb", self.mb, -100.0, 400.0),
            ("ml", self.ml, -100.0, 400.0),
            ("gap", self.gap, 0.0, 200.0),
            ("minW", self.min_w, 0.0, 4000.0),
            ("minH", self.min_h, 0.0, 4000.0),
            ("grow", self.grow, 0.0, 100.0),
            ("size", self.size, 8.0, 72.0),
            ("scale", self.scale, 0.5, 3.0),
            ("weight", self.weight, 100.0, 900.0),
            ("lineHeight", self.line_height, 8.0, 120.0),
            ("tracking", self.tracking, -4.0, 20.0),
        ];
        for (name, value, low, high) in ranges {
            check_range(&format!("{at}.set.{name}"), value, low, high, errors);
        }
        if let Some(icon) = &self.icon {
            check_icon(&format!("{at}.set.icon"), icon, errors);
        }
    }
}

pub(super) fn check_range(at: &str, value: Option<f32>, low: f32, high: f32, errors: &mut Vec<String>) {
    if let Some(v) = value
        && !(low..=high).contains(&v)
    {
        errors.push(format!("{at} is {v}, but it must be between {low} and {high}"));
    }
}

fn check_icon(at: &str, name: &str, errors: &mut Vec<String>) {
    if !super::ICON_NAMES.contains(&name) {
        errors.push(format!(
            "{at}: no icon is called \"{name}\" (there are {})",
            super::ICON_NAMES.join(", ")
        ));
    }
}

pub fn is_valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl UiSpec {
    /// Everything about the document that r3 won't do, one message each.
    fn check(&self, errors: &mut Vec<String>) {
        self.check_themes(errors);
        check_range("layout.textScale", self.layout.text_scale, 0.75, 1.6, errors);
        check_range("layout.zoom", self.layout.zoom, 0.7, 1.75, errors);
        if let Some(Len::Points(w)) = self.layout.chat_width {
            check_range("layout.chatWidth", Some(w), 480.0, 2400.0, errors);
        }
        for (at, w, [low, _, high]) in [
            ("layout.sidebarWidth", self.layout.sidebar_width, SIDEBAR_W),
            ("layout.rightPanelWidth", self.layout.right_panel_width, RIGHT_PANEL_W),
        ] {
            check_range(at, w, low, high, errors);
        }

        if self.rules.len() > MAX_RULES {
            errors.push(format!("there are {} rules; the most is {MAX_RULES}", self.rules.len()));
        }
        for (id, rule) in &self.rules {
            let at = format!("rules.{id}");
            if !is_valid_id(id) {
                errors.push(format!("{at}: a rule's name is letters, digits, - and _"));
            }
            rule.set.check(&at, errors);
            let key = rule.target.key.as_deref();
            if let Some(key) = key {
                if key.trim_matches('*').is_empty() && rule.target.within.is_none() {
                    errors.push(format!("{at}: \"{key}\" matches everything; name a key"));
                }
                if let Some(why) = protect::why_protected(key) {
                    errors.push(format!("{at}: \"{key}\" can't be customized: {why}"));
                }
                if rule.set.hide == Some(true) && (key == "nav-rail" || key == "nav-bar") {
                    errors.push(format!("{at}: to hide the rail, set layout.rail to \"hidden\""));
                }
                let pane = match key {
                    "sidebar-pane" | "sidebar-shell" | "sidebar" => Some("layout.sidebarWidth"),
                    "inspector-pane" | "right-panel-root" => Some("layout.rightPanelWidth"),
                    _ => None,
                };
                if let Some(setting) = pane
                    && (rule.set.w.is_some() || rule.set.min_w.is_some() || rule.set.max_w.is_some())
                {
                    errors.push(format!("{at}: to change how wide \"{key}\" is, set {setting}"));
                }
                if rule.set.hide == Some(true) && protect::is_structural(key) {
                    errors.push(format!(
                        "{at}: \"{key}\" holds the rest of the window and can't be hidden"
                    ));
                }
            }
            if let Some(page) = &rule.target.page
                && !PAGES.contains(&page.as_str())
            {
                errors.push(format!("{at}.match.page must be one of {}", PAGES.join(", ")));
            }
            if let Some(place) = &rule.place {
                match key {
                    None => errors.push(format!("{at}: a move needs match.key")),
                    Some(key) if protect::is_structural(key) => {
                        errors.push(format!("{at}: \"{key}\" can't be moved"));
                    }
                    Some(key) if key == place.key() => {
                        errors.push(format!("{at}: \"{key}\" can't be moved beside itself"));
                    }
                    Some(_) => {}
                }
                if let Some(why) = protect::why_protected(place.key()) {
                    errors.push(format!("{at}: can't move into \"{}\": {why}", place.key()));
                }
            } else if rule.set == Style::default() {
                errors.push(format!("{at} changes nothing; give it a \"set\" or a \"move\""));
            }
        }

        if self.panels.len() > MAX_PANELS {
            errors.push(format!("there are {} panels; the most is {MAX_PANELS}", self.panels.len()));
        }
        let mut seen_panel_lower: std::collections::BTreeMap<String, &str> =
            std::collections::BTreeMap::new();
        for (id, panel) in &self.panels {
            let at = format!("panels.{id}");
            if !is_valid_id(id) {
                errors.push(format!("{at}: a panel's name is letters, digits, - and _"));
            } else if let Some(prev) = seen_panel_lower.insert(id.to_ascii_lowercase(), id) {
                errors.push(format!(
                    "{at}: \"{id}\" collides with panel \"{prev}\" on case-insensitive file systems"
                ));
            }
            let is_floating = matches!(
                panel.place,
                Place::Slot(Slot::FloatTopRight | Slot::FloatBottomRight | Slot::FloatBottomLeft)
            );
            let max_w = if is_floating { 480.0 } else { 1600.0 };
            let max_h = if is_floating { 560.0 } else { 2000.0 };
            check_range(&format!("{at}.width"), panel.width, 24.0, max_w, errors);
            check_range(&format!("{at}.height"), panel.height, 12.0, max_h, errors);
            if let Some(icon) = &panel.icon {
                check_icon(&format!("{at}.icon"), icon, errors);
            }
            match &panel.place {
                Place::Replace(key) if protect::is_structural(key) => {
                    errors.push(format!("{at}: \"{key}\" can't be replaced"));
                }
                Place::Replace(key) => {
                    if let Some(why) = protect::why_protected(key) {
                        errors.push(format!("{at}: can't replace \"{key}\": {why}"));
                    }
                }
                Place::At(anchor) => {
                    if let Some(why) = protect::why_protected(anchor.key()) {
                        errors.push(format!("{at}: can't go by \"{}\": {why}", anchor.key()));
                    }
                }
                Place::Slot(_) => {}
            }
        }

        for (keys, command) in &self.shortcuts {
            if let Err(why) = super::shortcut::parse(keys) {
                errors.push(format!("shortcuts.\"{keys}\": {why}"));
            }
            if let Err(why) = super::command::Command::parse(command) {
                errors.push(format!("shortcuts.\"{keys}\": {why}"));
            } else if let Some(id) = page_of(command)
                && !self.panels.contains_key(id)
            {
                errors.push(format!("shortcuts.\"{keys}\": there is no page \"{id}\""));
            }
        }
    }
}

/// One change an agent asked for: a patch to the document, and source for panels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub name: String,
    /// Shown for the user to try, not applied by itself.
    pub propose: bool,
    /// Starts from r3 as it ships instead of from what is there, but for the saved themes.
    pub replace: bool,
    pub patch: Map<String, Value>,
    pub sources: BTreeMap<String, String>,
}

impl Change {
    pub fn parse(json: &str) -> Result<Change, String> {
        let value: Value = serde_json::from_str(json)
            .map_err(|e| format!("the r3-ui block is not valid JSON: {e}"))?;
        let Value::Object(mut patch) = value else {
            return Err("the r3-ui block must be a JSON object".to_owned());
        };
        let mut change = Change::default();
        match patch.remove("name") {
            None => {}
            Some(Value::String(name)) => change.name = name.trim().chars().take(80).collect(),
            Some(_) => return Err("name must be a string".to_owned()),
        }
        for (field, flag) in
            [("propose", &mut change.propose), ("replace", &mut change.replace)]
        {
            match patch.remove(field) {
                None => {}
                Some(Value::Bool(on)) => *flag = on,
                Some(_) => return Err(format!("{field} must be true or false")),
            }
        }
        move_sizes(&mut patch);
        change.patch = patch;
        Ok(change)
    }

    /// The document this change makes of `doc`, or everything wrong with it.
    pub fn apply_to(&self, doc: &UiDoc) -> Result<UiDoc, Vec<String>> {
        let mut base = if self.replace { doc.plain() } else { doc.clone() };
        let mut errors = Vec::new();
        let mut patch = self.patch.clone();
        if let Some(themes) = patch.remove("themes") {
            base.spec.change_themes(&themes, &mut errors);
        }
        if let Some(theme) = patch.remove("theme") {
            base.spec.change_theme(&theme, &self.name, &mut errors);
        }
        let mut value = serde_json::to_value(&base.spec).map_err(|e| vec![e.to_string()])?;
        merge(&mut value, &Value::Object(patch));
        let spec = read_spec(value, &mut errors);

        let mut sources = base.sources;
        for (id, source) in &self.sources {
            if !spec.panels.contains_key(id) {
                errors.push(format!(
                    "there is source for panel \"{id}\", but panels.{id} doesn't say where it goes"
                ));
            }
            sources.insert(id.clone(), source.clone());
        }
        sources.retain(|id, _| spec.panels.contains_key(id));
        let doc = UiDoc { spec, sources };
        doc.check(&mut errors);
        if errors.is_empty() { Ok(doc) } else { Err(errors) }
    }
}

/// Puts the sizes that were once in the theme where they are now.
fn move_sizes(doc: &mut Map<String, Value>) {
    if doc.get("layout").is_some_and(|layout| !layout.is_object()) {
        return;
    }
    let Some(Value::Object(theme)) = doc.get_mut("theme") else { return };
    let sizes: Vec<(&str, Value)> =
        ["textScale", "zoom"].into_iter().filter_map(|name| Some((name, theme.remove(name)?))).collect();
    if sizes.is_empty() {
        return;
    }
    if let Value::Object(layout) =
        doc.entry("layout").or_insert_with(|| Value::Object(Map::new()))
    {
        for (name, size) in sizes {
            layout.entry(name).or_insert(size);
        }
    }
}

/// Reads each part by itself, so one mistake doesn't hide the next and every message says where.
fn read_spec(value: Value, errors: &mut Vec<String>) -> UiSpec {
    fn part<T: serde::de::DeserializeOwned + Default>(
        at: &str,
        value: Value,
        errors: &mut Vec<String>,
    ) -> T {
        serde_json::from_value(value).unwrap_or_else(|e| {
            errors.push(format!("{at}: {e}"));
            T::default()
        })
    }
    fn entries<T: serde::de::DeserializeOwned>(
        at: &str,
        value: Value,
        errors: &mut Vec<String>,
    ) -> BTreeMap<String, T> {
        let Value::Object(map) = value else {
            errors.push(format!("{at} must be an object that names each of them"));
            return BTreeMap::new();
        };
        map.into_iter()
            .filter_map(|(id, value)| match serde_json::from_value(value) {
                Ok(entry) => Some((id, entry)),
                Err(e) => {
                    errors.push(format!("{at}.{id}: {e}"));
                    None
                }
            })
            .collect()
    }

    let mut spec = UiSpec::default();
    let Value::Object(map) = value else {
        errors.push("the document must be an object".to_owned());
        return spec;
    };
    let mut own = None;
    for (name, value) in map {
        match name.as_str() {
            "theme" => match value {
                Value::String(name) => spec.theme = Some(name),
                // The theme itself is from before themes had names, or written by hand.
                Value::Object(mut theme) => {
                    let name = match theme.remove("name") {
                        Some(Value::String(name)) => clean_name(&name),
                        _ => UNNAMED.to_owned(),
                    };
                    let theme: Theme = part("theme", Value::Object(theme), errors);
                    own = Some((name, theme)).filter(|(_, theme)| *theme != Theme::default());
                }
                Value::Null => {}
                other => errors.push(format!("theme must be the name of a theme, not {other}")),
            },
            "themes" => spec.themes = entries("themes", value, errors),
            "layout" => spec.layout = part("layout", value, errors),
            "rules" => spec.rules = entries("rules", value, errors),
            "panels" => spec.panels = entries("panels", value, errors),
            "shortcuts" => spec.shortcuts = entries("shortcuts", value, errors),
            other => errors.push(format!(
                "there is no \"{other}\" (there are name, propose, replace, theme, themes, \
                 layout, rules, panels, shortcuts)"
            )),
        }
    }
    if let Some((name, theme)) = own {
        spec.themes.insert(name.clone(), theme);
        spec.theme = Some(name);
    }
    spec.settle_themes();
    spec
}

/// Reads a whole document that can be written by hand (`ui.json`). `name` finds a name for its
/// theme when it is from before themes had them.
pub fn read_document(
    json: &str,
    mut sources: BTreeMap<String, String>,
    name: impl FnOnce(&Theme) -> Option<String>,
) -> Result<UiDoc, Vec<String>> {
    let change = Change::parse(json).map_err(|e| vec![e])?;
    // `null` says as much as nothing.
    let mut value = Value::Object(Map::new());
    merge(&mut value, &Value::Object(change.patch));
    let mut errors = Vec::new();
    let mut spec = read_spec(value, &mut errors);
    spec.name_theme(name);
    // A panel file nobody placed is a draft, not a mistake.
    sources.retain(|id, _| spec.panels.contains_key(id));
    let doc = UiDoc { spec, sources };
    doc.check(&mut errors);
    if errors.is_empty() { Ok(doc) } else { Err(errors) }
}

/// JSON merge patch (RFC 7396): objects merge, `null` removes, anything else replaces. A rule or a
/// panel is replaced whole only where the patch says so, so an agent can change one property.
pub(super) fn merge(into: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *into = patch.clone();
        return;
    };
    if !into.is_object() {
        *into = Value::Object(Map::new());
    }
    let Some(target) = into.as_object_mut() else { return };
    for (name, value) in patch {
        if value.is_null() {
            target.remove(name);
        } else if is_place(name, value) {
            // One place takes over from another; merged, they would be two places at once.
            target.insert(name.clone(), value.clone());
        } else {
            merge(target.entry(name.clone()).or_insert(Value::Null), value);
        }
    }
}

fn is_place(name: &str, value: &Value) -> bool {
    matches!(name, "place" | "move" | "match")
        && (value.is_object() || value.is_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(json: &str) -> Change {
        Change::parse(json).expect("valid")
    }

    #[test]
    fn a_change_merges_into_what_is_there_and_null_removes() {
        let doc = change(
            r##"{"name":"Warm","theme":{"canvas":"#1c1917","accent":"#d97706"},
                "rules":{"title":{"match":"toolbar-thread-title","set":{"size":15,"color":"accent"}}}}"##,
        )
        .apply_to(&UiDoc::default())
        .expect("applies");
        assert_eq!(doc.spec.current_theme().accent, Some(Paint::from("#d97706")));

        let next = change(r##"{"theme":{"accent":null,"radius":4},"rules":{"title":{"set":{"color":null}}}}"##)
            .apply_to(&doc)
            .expect("applies");
        assert_eq!(next.spec.current_theme().accent, None);
        assert_eq!(next.spec.current_theme().canvas, Some(Paint::from("#1c1917")), "the rest stays");
        assert_eq!(next.spec.rules["title"].set.size, Some(15.0));
        assert_eq!(next.spec.rules["title"].set.color, None);

        let gone = change(r#"{"rules":{"title":null}}"#).apply_to(&next).expect("applies");
        assert!(gone.spec.rules.is_empty());
        let fresh = change(r#"{"replace":true,"layout":{"rail":"right"}}"#).apply_to(&next).unwrap();
        assert_eq!(fresh.spec.theme, None);
        assert_eq!(fresh.spec.themes, next.spec.themes, "the themes are kept");
        assert_eq!(fresh.spec.layout.rail, Some(RailSide::Right));
    }

    #[test]
    fn every_mistake_is_named_with_what_would_work() {
        let errors = change(
            r##"{"theme":{"colors":{"bakground":"#000"},"textScale":9},
                "rules":{"a":{"match":"nav-rail","set":{"colour":"#fff"}},
                         "b":{"match":"nav-rail"},
                         "c":{"match":"question/*","set":{"hide":true}},
                         "d":{"match":"rail-shell","set":{"hide":true}},
                         "e":{"match":"*","set":{"hide":true}}},
                "panels":{"clock":{"place":"stausbar"},"notes":{"place":"page"}},
                "shortcuts":{"a":"palette","cmd+shift+y":"fly"}}"##,
        )
        .apply_to(&UiDoc::default())
        .expect_err("all wrong");
        for part in [
            "theme.colors.bakground is not a color role",
            "layout.textScale is 9",
            "rules.a: unknown field `colour`",
            "rules.b changes nothing",
            "rules.c: \"question/*\" can't be customized",
            "rules.d: \"rail-shell\" holds the rest",
            "rules.e: \"*\" matches everything",
            "no place is called \"stausbar\"",
            "panel \"notes\" has no source",
            "shortcuts.\"a\"",
            "shortcuts.\"cmd+shift+y\"",
        ] {
            assert!(errors.iter().any(|e| e.contains(part)), "{part} is missing from {errors:#?}");
        }
    }

    #[test]
    fn a_document_survives_the_trip_through_json() {
        let mut c = change(
            r##"{"theme":{"name":"Sea","canvas":"#0b2530","radius":2.5},
                "themes":{"Sand":{"light":{"canvas":"#faf6ef"},"dark":{"canvas":"#241f1a"}}},
                "layout":{"chatWidth":"full","textScale":1.1},
                "rules":{"m":{"match":{"key":"rail-usage","page":"threads"},"move":{"after":"rail-threads"}},
                         "s":{"match":"thread/*","set":{"w":"full","radius":2.5,"fill":"accent/12"}}},
                "panels":{"clock":{"place":{"before":"palette-toggle"},"title":"Clock"}},
                "shortcuts":{"cmd+shift+y":"page:usage"}}"##,
        );
        c.sources.insert("clock".to_owned(), "module.exports = {};".to_owned());
        let doc = c.apply_to(&UiDoc::default()).expect("applies");
        let json = serde_json::to_string_pretty(&doc.spec).unwrap();
        assert!(json.contains("\"radius\": 2.5") && json.contains("1.1"), "{json}");
        let back = read_document(&json, doc.sources.clone(), |_| None).expect("reads back");
        assert_eq!(back, doc);
        // What the history keeps goes the same way.
        let kept: UiDoc = serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(kept, doc);
    }

    #[test]
    fn a_new_place_takes_over_from_the_old_one() {
        let mut c = change(r#"{"panels":{"p":{"place":{"before":"nav-rail"}}}}"#);
        c.sources.insert("p".to_owned(), "x".to_owned());
        let doc = c.apply_to(&UiDoc::default()).unwrap();
        let moved = change(r#"{"panels":{"p":{"place":{"last":"nav-rail"}}}}"#).apply_to(&doc).unwrap();
        assert_eq!(moved.spec.panels["p"].place, Place::At(Anchor::Last("nav-rail".to_owned())));
        assert_eq!(moved.sources.len(), 1, "its source stays");
        let gone = change(r#"{"panels":{"p":null}}"#).apply_to(&moved).unwrap();
        assert!(gone.is_empty());
    }

    #[test]
    fn style_fields_lists_what_a_style_takes() {
        for name in style_fields() {
            let json = format!("{{\"{name}\":null}}");
            assert!(serde_json::from_str::<Style>(&json).is_ok(), "{name}");
        }
        let shown = serde_json::from_str::<Style>("{\"nope\":1}").unwrap_err().to_string();
        assert_eq!(shown.matches('`').count() / 2 - 1, style_fields().len(), "{shown}");
    }

    #[test]
    fn hub_band_slot_parses_checks_and_roundtrips() {
        let mut c = change(
            r#"{"panels":{"deploy":{"place":"hub-band","title":"Deploys"}},
                "rules":{"hubOnly":{"match":{"key":"hub-band","page":"hub"},"set":{"gap":12}}},
                "shortcuts":{"cmd+shift+h":"page:hub"}}"#,
        );
        c.sources.insert("deploy".to_owned(), "module.exports = { render() { return null; } };".to_owned());
        let doc = c.apply_to(&UiDoc::default()).expect("hub-band applies cleanly");
        assert_eq!(doc.spec.panels["deploy"].place, Place::Slot(Slot::HubBand));
        let json = serde_json::to_string(&doc.spec).unwrap();
        assert!(json.contains("\"hub-band\""), "{json}");
        let back = read_document(&json, doc.sources.clone(), |_| None).expect("reads back");
        assert_eq!(back, doc);
    }
}
