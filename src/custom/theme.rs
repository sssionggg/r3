#![forbid(unsafe_code)]

//! Themes: r3's own, which nothing changes, and the ones the user had an agent make, each saved
//! under its name.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::color::{Paint, ROLES, is_dark_color};
use super::spec::{UiSpec, check_range, is_default, merge};

pub const MAX_THEMES: usize = 24;
/// The most characters in a theme's name.
pub const MAX_NAME: usize = 40;
/// What r3's own theme is called, which no other can be.
pub const OWN_NAME: &str = "r3";
/// What a theme from before themes had names is saved under, until [`UiSpec::name_theme`].
pub const UNNAMED: &str = "";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
}

impl Appearance {
    pub const BOTH: [Appearance; 2] = [Appearance::Dark, Appearance::Light];

    pub fn of(dark: bool) -> Appearance {
        if dark { Appearance::Dark } else { Appearance::Light }
    }

    pub fn is_dark(self) -> bool {
        self == Appearance::Dark
    }

    pub fn other(self) -> Appearance {
        Appearance::of(!self.is_dark())
    }

    pub fn name(self) -> &'static str {
        if self.is_dark() { "dark" } else { "light" }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Theme {
    /// Makes it only dark or only light, when no canvas of its own does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canvas: Option<Paint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<Paint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Paint>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, Paint>,
    #[serde(skip_serializing_if = "is_default")]
    pub dark: Variant,
    #[serde(skip_serializing_if = "is_default")]
    pub light: Variant,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono_font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
}

/// Colors for one side of a theme only, dark or light, over the ones for both.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Variant {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canvas: Option<Paint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<Paint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Paint>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, Paint>,
}

impl Variant {
    const fn new() -> Variant {
        Variant { canvas: None, text: None, accent: None, colors: BTreeMap::new() }
    }
}

static R3S_OWN: Theme = Theme {
    appearance: None,
    canvas: None,
    text: None,
    accent: None,
    colors: BTreeMap::new(),
    dark: Variant::new(),
    light: Variant::new(),
    font: None,
    mono_font: None,
    radius: None,
};

/// The side a background of this color is for.
fn side_of(canvas: Option<&Paint>) -> Option<Appearance> {
    canvas?.fixed().map(|color| Appearance::of(is_dark_color(color)))
}

/// Whether `patch` gives what is at `path` a value, such as `/dark/canvas`.
fn says(patch: &Value, path: &str) -> bool {
    patch.pointer(path).is_some_and(|value| !value.is_null())
}

/// Whether there is anything in `patch` but `null`s, which only take away.
fn has_values(patch: &Value) -> bool {
    match patch {
        Value::Null => false,
        Value::Object(inner) => inner.values().any(has_values),
        _ => true,
    }
}

impl Theme {
    pub fn variant(&self, side: Appearance) -> &Variant {
        match side {
            Appearance::Dark => &self.dark,
            Appearance::Light => &self.light,
        }
    }

    /// The background it has for `side`: the one just for that, or the one for both if it fits.
    pub fn canvas_for(&self, side: Appearance) -> Option<&Paint> {
        let canvas = self.variant(side).canvas.as_ref().or(self.canvas.as_ref());
        canvas.filter(|canvas| side_of(Some(canvas)) == Some(side))
    }

    /// The only side it has a background for. `None` when that is both or neither, since r3's own
    /// backgrounds are there for either.
    fn canvas_side(&self) -> Option<Appearance> {
        match Appearance::BOTH.map(|side| self.canvas_for(side).is_some()) {
            [true, false] => Some(Appearance::Dark),
            [false, true] => Some(Appearance::Light),
            _ => None,
        }
    }

    /// Dark or light when it is only that, and `None` when it can be either, as r3's own can.
    pub fn only(&self) -> Option<Appearance> {
        self.appearance.or_else(|| self.canvas_side())
    }

    /// Lets the canvas decide whether it is dark or light, when there is one.
    fn settle(&mut self) {
        if self.canvas_side().is_some() {
            self.appearance = None;
        }
    }

    /// Takes out what would hide the colors in `patch`, so that what was asked for shows.
    fn make_way(&mut self, patch: &Value) {
        if ["/canvas", "/dark/canvas", "/light/canvas"].iter().any(|path| says(patch, path)) {
            self.appearance = None;
        }
        for (side, own) in [("dark", &mut self.dark), ("light", &mut self.light)] {
            let covers = |field: &str| {
                says(patch, &format!("/{field}")) && !says(patch, &format!("/{side}/{field}"))
            };
            own.canvas = own.canvas.take().filter(|_| !covers("canvas"));
            own.text = own.text.take().filter(|_| !covers("text"));
            own.accent = own.accent.take().filter(|_| !covers("accent"));
            own.colors.retain(|role, _| !says(patch, &format!("/colors/{role}")));
        }
    }

    /// The theme that `patch` makes of this one. `at` is where the patch is, for the messages.
    fn changed(&self, patch: &Value, at: &str, errors: &mut Vec<String>) -> Theme {
        let mut base = self.clone();
        base.make_way(patch);
        let mut value = serde_json::to_value(&base).unwrap_or_default();
        merge(&mut value, patch);
        let mut theme: Theme = match serde_json::from_value(value) {
            Ok(theme) => theme,
            Err(e) => {
                errors.push(format!("{at}: {e}"));
                return base;
            }
        };
        let asked = theme.appearance.filter(|_| says(patch, "/appearance"));
        if let (Some(asked), Some(fits)) = (asked, theme.canvas_side())
            && asked != fits
        {
            errors.push(format!(
                "{at}.canvas is a {} color, but {at}.appearance is \"{}\"; to give each its own \
                 canvas, use {at}.dark.canvas and {at}.light.canvas",
                fits.name(),
                asked.name()
            ));
        }
        for side in Appearance::BOTH {
            let name = side.name();
            if says(patch, &format!("/{name}/canvas"))
                && side_of(theme.variant(side).canvas.as_ref()) == Some(side.other())
            {
                errors.push(format!("{at}.{name}.canvas is a {} color", side.other().name()));
            }
        }
        theme.settle();
        theme
    }

    fn check(&self, at: &str, errors: &mut Vec<String>) {
        check_range(&format!("{at}.radius"), self.radius, 0.0, 28.0, errors);
        let sides = [
            (String::new(), &self.colors, [&self.canvas, &self.text, &self.accent]),
            (".dark".to_owned(), &self.dark.colors, self.dark.seeds()),
            (".light".to_owned(), &self.light.colors, self.light.seeds()),
        ];
        for (side, colors, seeds) in sides {
            for name in colors.keys().filter(|name| !ROLES.contains(&name.as_str())) {
                errors.push(format!(
                    "{at}{side}.colors.{name} is not a color role (there are {})",
                    ROLES.join(", ")
                ));
            }
            for (name, seed) in ["canvas", "text", "accent"].into_iter().zip(seeds) {
                if seed.as_ref().is_some_and(|p| !p.is_solid()) {
                    errors.push(format!(
                        "{at}{side}.{name} must be a solid color such as \"#1c1917\""
                    ));
                }
            }
        }
    }
}

impl Variant {
    fn seeds(&self) -> [&Option<Paint>; 3] {
        [&self.canvas, &self.text, &self.accent]
    }
}

/// `name` on one line, without what can't be seen.
pub(super) fn clean_name(name: &str) -> String {
    let words = name.split_whitespace().map(|word| word.replace(char::is_control, ""));
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn is_own_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(OWN_NAME)
}

/// The themes of a document.
impl UiSpec {
    /// The theme in use, which has nothing in it when that is r3's own.
    pub fn current_theme(&self) -> &Theme {
        self.theme.as_ref().and_then(|name| self.themes.get(name)).unwrap_or(&R3S_OWN)
    }

    /// The name of the saved theme `name` means, which can be written in another case.
    fn theme_called(&self, name: &str) -> Option<&String> {
        let same = |known: &&String| known.to_lowercase() == name.to_lowercase();
        self.themes.get_key_value(name).map(|(known, _)| known).or_else(|| self.themes.keys().find(same))
    }

    /// Puts the theme `name` in use, or r3's own. Returns whether there is such a theme.
    pub fn use_theme(&mut self, name: Option<&str>) -> bool {
        let there = name.is_none_or(|name| self.themes.contains_key(name));
        if there {
            self.theme = name.map(str::to_owned);
        }
        there
    }

    /// Deletes the theme `name`. Where it is in use, r3's own takes its place.
    pub fn delete_theme(&mut self, name: &str) {
        self.themes.remove(name);
        self.theme = self.theme.take().filter(|current| current != name);
    }

    /// Adds the themes of `other` that aren't here.
    pub fn keep_themes(&mut self, other: &UiSpec) {
        for (name, theme) in &other.themes {
            self.themes.entry(name.clone()).or_insert_with(|| theme.clone());
        }
    }

    /// A name for a new theme, after `wanted` as far as that isn't taken.
    fn free_name(&self, wanted: &str) -> String {
        let clean = clean_name(wanted);
        let short = match clean.len().checked_sub(" theme".len()) {
            Some(end) if clean.is_char_boundary(end) && clean[end..].eq_ignore_ascii_case(" theme") => {
                &clean[..end]
            }
            _ => clean.as_str(),
        };
        let base = if short.is_empty() { "My theme" } else { short };
        let cut = |most: usize| base.chars().take(most).collect::<String>().trim_end().to_owned();
        std::iter::once(cut(MAX_NAME))
            .chain((2..).map(|n| format!("{} {n}", cut(MAX_NAME - 4))))
            .find(|name| !is_own_name(name) && self.theme_called(name).is_none())
            .unwrap_or_default()
    }

    /// Finds a name for the theme of a document from before themes had names, which had only that
    /// one. What the user had picked in Settings was in it as well: a theme for the other side was
    /// put aside, so it is saved but not in use.
    pub fn name_theme(&mut self, name: impl FnOnce(&Theme) -> Option<String>) {
        let Some(mut theme) = self.themes.remove(UNNAMED) else { return };
        let picked = theme.appearance;
        let wanted = name(&theme).unwrap_or_default();
        let name = self.free_name(&wanted);
        let aside = matches!((picked, theme.canvas_side()), (Some(is), Some(fits)) if is != fits);
        // Which of two sides to show isn't up to the theme any more.
        if Appearance::BOTH.iter().any(|side| theme.canvas_for(*side).is_some()) {
            theme.appearance = None;
        }
        self.themes.insert(name.clone(), theme);
        self.theme = (!aside).then_some(name);
    }

    /// Makes themes that were just read consistent.
    pub(super) fn settle_themes(&mut self) {
        let named = self.themes.iter_mut().filter(|(name, _)| *name != UNNAMED);
        named.for_each(|(_, theme)| theme.settle());
    }

    /// Changes or adds saved themes by name, whether they are in use or not. `null` deletes one.
    pub(super) fn change_themes(&mut self, patch: &Value, errors: &mut Vec<String>) {
        let Value::Object(patch) = patch else {
            errors.push(
                "themes must be an object that names each of them; `null` for one deletes it"
                    .to_owned(),
            );
            return;
        };
        for (name, patch) in patch {
            let known = self.theme_called(&clean_name(name)).cloned();
            match patch {
                Value::Null => {
                    if let Some(known) = known {
                        self.delete_theme(&known);
                    }
                }
                Value::Object(_) => {
                    let name = known.unwrap_or_else(|| clean_name(name));
                    self.change_saved(&name, patch, &format!("themes.{name}"), errors);
                }
                other => errors.push(format!("themes.{name} must be an object, not {other}")),
            }
        }
    }

    /// Changes the theme in use, or puts the one that `patch` names in use first. A name that is
    /// new starts a theme from r3's own, and so does a change to r3's own, which is named after
    /// the change it is in (`change`).
    pub(super) fn change_theme(&mut self, patch: &Value, change: &str, errors: &mut Vec<String>) {
        let mut fields = match patch {
            Value::Null | Value::String(_) => {
                Map::from_iter([("name".to_owned(), patch.clone())])
            }
            Value::Object(fields) => fields.clone(),
            other => {
                errors.push(format!("theme must be an object with colors and so on, not {other}"));
                return;
            }
        };
        let named = match fields.remove("name") {
            None => self.theme.clone(),
            Some(Value::Null) => None,
            Some(Value::String(name)) => {
                let name = clean_name(&name);
                Some(self.theme_called(&name).cloned().unwrap_or(name))
            }
            Some(other) => {
                errors.push(format!("theme.name must be a string, not {other}"));
                return;
            }
        };
        let patch = Value::Object(fields);
        let named = named.filter(|name| !is_own_name(name) || has_values(&patch));
        let Some(name) = named.or_else(|| has_values(&patch).then(|| self.free_name(change))) else {
            self.theme = None;
            return;
        };
        if self.change_saved(&name, &patch, "theme", errors) {
            self.theme = Some(name);
        }
    }

    /// Changes the theme `name`, or makes it. Returns whether it is there now.
    fn change_saved(&mut self, name: &str, patch: &Value, at: &str, errors: &mut Vec<String>) -> bool {
        let before = errors.len();
        let there = self.themes.get(name);
        let theme = there.unwrap_or(&R3S_OWN).changed(patch, at, errors);
        if there.is_none() && theme == R3S_OWN {
            if errors.len() == before {
                errors.push(format!(
                    "there is no theme called \"{name}\" yet; to make it, say how it looks (there \
                     are {})",
                    self.theme_names()
                ));
            }
            return false;
        }
        self.themes.insert(name.to_owned(), theme);
        true
    }

    fn theme_names(&self) -> String {
        let names = self.themes.keys().map(String::as_str);
        std::iter::once("r3's own").chain(names).collect::<Vec<_>>().join(", ")
    }

    pub(super) fn check_themes(&self, errors: &mut Vec<String>) {
        if self.themes.len() > MAX_THEMES {
            errors.push(format!(
                "there are {} themes; the most is {MAX_THEMES}, so one has to be deleted first \
                 (there are {})",
                self.themes.len(),
                self.theme_names()
            ));
        }
        if let Some(name) = self.theme.as_ref().filter(|name| !self.themes.contains_key(*name)) {
            errors.push(format!("there is no theme \"{name}\" (there are {})", self.theme_names()));
        }
        for (name, theme) in &self.themes {
            let current = self.theme.as_ref() == Some(name);
            theme.check(&if current { "theme".to_owned() } else { format!("themes.{name}") }, errors);
            if is_own_name(name) {
                errors.push(format!(
                    "\"{name}\" is r3's own theme, which stays as it is; give this one another name"
                ));
            } else if name.is_empty() || *name != clean_name(name) {
                errors.push("a theme's name is a few words on one line".to_owned());
            } else if name.chars().count() > MAX_NAME {
                errors.push(format!(
                    "\"{name}\" is too long; a theme's name is at most {MAX_NAME} characters"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::spec::{Change, UiDoc, read_document};

    fn change(json: &str) -> Change {
        Change::parse(json).expect("valid")
    }

    fn after(doc: &UiDoc, json: &str) -> UiDoc {
        change(json).apply_to(doc).unwrap_or_else(|e| panic!("{json}: {e:?}"))
    }

    fn names(doc: &UiDoc) -> Vec<&str> {
        doc.spec.themes.keys().map(String::as_str).collect()
    }

    fn current(doc: &UiDoc) -> Option<&str> {
        doc.spec.theme.as_deref()
    }

    const PAPER: &str = r##"{"name":"Warm paper","theme":{"name":"Warm paper","canvas":"#f6efe2",
        "text":"#3b2f25","accent":"#b4532a","radius":14,"font":"Georgia"}}"##;
    const NAVY: &str = r##"{"name":"Navy","theme":{"name":"Navy","canvas":"#0b1020"}}"##;

    #[test]
    fn a_new_name_starts_from_r3s_own_and_keeps_the_others() {
        let paper = after(&UiDoc::default(), PAPER);
        let both = after(&paper, NAVY);
        assert_eq!((names(&both), current(&both)), (vec!["Navy", "Warm paper"], Some("Navy")));
        let navy = both.spec.current_theme();
        assert_eq!((navy.radius, &navy.font, &navy.accent), (None, &None, &None), "nothing leaks in");
        assert_eq!(both.spec.themes["Warm paper"], paper.spec.themes["Warm paper"]);

        // Its name puts one in use again, however that is written, with a change or without.
        let back = after(&both, r#"{"theme":{"name":"warm  Paper"}}"#);
        assert_eq!(current(&back), Some("Warm paper"));
        assert_eq!(back.spec.themes, both.spec.themes);
        assert_eq!(after(&both, r#"{"theme":"Warm paper"}"#), back);
        let round = after(&both, r#"{"theme":{"name":"Warm paper","radius":2}}"#);
        assert_eq!(round.spec.current_theme().radius, Some(2.0));
        assert_eq!(round.spec.themes["Navy"], both.spec.themes["Navy"]);
    }

    #[test]
    fn a_change_without_a_name_is_to_the_theme_in_use() {
        let both = after(&after(&UiDoc::default(), PAPER), NAVY);
        let blue = after(&both, r##"{"name":"Blue accent","theme":{"accent":"#60a5fa"}}"##);
        assert_eq!((names(&blue), current(&blue)), (vec!["Navy", "Warm paper"], Some("Navy")));
        assert_eq!(blue.spec.current_theme().accent, Some(Paint::from("#60a5fa")));
        assert_eq!(blue.spec.themes["Warm paper"], both.spec.themes["Warm paper"]);
    }

    #[test]
    fn r3s_own_theme_is_never_changed() {
        let none = UiDoc::default();
        for (json, name) in [
            (r##"{"name":"Blue accent","theme":{"accent":"#60a5fa"}}"##, "Blue accent"),
            (r##"{"name":"Deep sea theme","theme":{"canvas":"#0b2530"}}"##, "Deep sea"),
            (r##"{"name":"r3","theme":{"canvas":"#0b2530"}}"##, "r3 2"),
            (r##"{"theme":{"canvas":"#0b2530"}}"##, "My theme"),
        ] {
            assert_eq!(current(&after(&none, json)), Some(name), "{json}");
        }
        // The same change again makes another theme, and doesn't write over the first.
        let blue = after(&none, r##"{"name":"Blue","theme":{"accent":"#60a5fa"}}"##);
        let own = after(&blue, r#"{"theme":null}"#);
        assert_eq!((names(&own), current(&own)), (vec!["Blue"], None));
        let again = after(&own, r##"{"name":"Blue","theme":{"accent":"#1d4ed8"}}"##);
        assert_eq!((names(&again), current(&again)), (vec!["Blue", "Blue 2"], Some("Blue 2")));
        // Nothing to say is nothing to make a theme of.
        for json in [r#"{"theme":{"accent":null}}"#, r#"{"theme":{}}"#, r#"{"theme":{"dark":{}}}"#] {
            assert_eq!(after(&none, json), none, "{json}");
        }
        assert_eq!(after(&blue, r#"{"theme":{"name":"r3"}}"#), own);
        let errors = change(r##"{"theme":{"name":"R3","accent":"#60a5fa"}}"##).apply_to(&none);
        assert!(errors.unwrap_err()[0].contains("r3's own theme"));
    }

    #[test]
    fn sizes_arent_part_of_a_theme() {
        let large = after(&UiDoc::default(), r#"{"name":"Larger","theme":{"textScale":1.2,"zoom":1.1}}"#);
        assert_eq!((names(&large), current(&large)), (vec![], None), "that makes no theme");
        let paper = after(&large, PAPER);
        for doc in [&paper, &after(&paper, NAVY), &after(&paper, r#"{"theme":null}"#)] {
            assert_eq!((doc.spec.layout.text_scale, doc.spec.layout.zoom), (Some(1.2), Some(1.1)));
        }
        assert_eq!(after(&paper, r#"{"theme":{"textScale":null}}"#).spec.layout.text_scale, None);
    }

    #[test]
    fn starting_over_keeps_the_themes() {
        let both = after(&after(&UiDoc::default(), PAPER), NAVY);
        let moved = after(&both, r#"{"layout":{"rail":"right"}}"#);
        let over = after(&moved, r#"{"replace":true,"layout":{"chatWidth":900}}"#);
        assert_eq!((names(&over), current(&over)), (vec!["Navy", "Warm paper"], None));
        assert_eq!(over.spec.layout.rail, None);
        // A theme that comes with it is a new one, unless it names one that is there.
        let red = after(&moved, r##"{"replace":true,"name":"Red","theme":{"accent":"#b91c1c"}}"##);
        assert_eq!((names(&red), current(&red)), (vec!["Navy", "Red", "Warm paper"], Some("Red")));
        let paper = after(&moved, r#"{"replace":true,"theme":{"name":"Warm paper"}}"#);
        assert_eq!(paper.spec.themes, both.spec.themes);
        assert_eq!(current(&paper), Some("Warm paper"));
    }

    #[test]
    fn themes_can_be_changed_and_deleted_by_name() {
        let both = after(&after(&UiDoc::default(), PAPER), NAVY);
        let round = after(&both, r#"{"themes":{"Warm paper":{"radius":0}}}"#);
        assert_eq!(round.spec.themes["Warm paper"].radius, Some(0.0));
        assert_eq!(current(&round), Some("Navy"));
        let gone = after(&both, r#"{"themes":{"navy":null,"Never there":null}}"#);
        assert_eq!((names(&gone), current(&gone)), (vec!["Warm paper"], None));
        // Another name for one is a new one without the old.
        let renamed = r##"{"theme":{"name":"Night","canvas":"#0b1020"},"themes":{"Navy":null}}"##;
        assert_eq!(names(&after(&both, renamed)), ["Night", "Warm paper"]);
        for all in [r#"{"themes":null}"#, r#"{"themes":[]}"#, r#"{"themes":{"Navy":1}}"#, r#"{"theme":1}"#] {
            assert!(change(all).apply_to(&both).is_err(), "{all}");
        }
    }

    #[test]
    fn names_and_how_many_there_are_have_limits() {
        let named = |name: &str| {
            format!(r##"{{"theme":{{"name":{},"canvas":"#0b1020"}}}}"##, Value::from(name))
        };
        let long = "a".repeat(MAX_NAME);
        assert_eq!(current(&after(&UiDoc::default(), &named(&long))), Some(long.as_str()));
        let one_line = after(&UiDoc::default(), &named(" Two\n lines\u{7} "));
        assert_eq!(current(&one_line), Some("Two lines"));
        for bad in ["", " \n", &"a".repeat(MAX_NAME + 1)] {
            assert!(change(&named(bad)).apply_to(&UiDoc::default()).is_err(), "{bad:?}");
        }
        // One that is named after its change is made to fit.
        let words = format!(r##"{{"name":"{}","theme":{{"canvas":"#0b1020"}}}}"##, "ab ".repeat(30));
        let mut doc = after(&UiDoc::default(), &words);
        for _ in 1..MAX_THEMES {
            doc = after(&after(&doc, r#"{"theme":null}"#), &words);
        }
        assert_eq!(doc.spec.themes.len(), MAX_THEMES, "each has a name of its own");
        assert!(names(&doc).iter().all(|name| name.chars().count() <= MAX_NAME), "{:?}", names(&doc));
        let errors = change(&named("One more")).apply_to(&doc).unwrap_err();
        assert!(errors[0].contains("the most is 24"), "{errors:?}");
    }

    #[test]
    fn a_name_nobody_knows_needs_a_look() {
        let paper = after(&UiDoc::default(), PAPER);
        let errors = change(r#"{"theme":{"name":"Midnight"}}"#).apply_to(&paper).unwrap_err();
        assert!(errors[0].contains("\"Midnight\"") && errors[0].contains("Warm paper"), "{errors:?}");
    }

    #[test]
    fn the_canvas_says_whether_a_theme_is_dark_or_light() {
        let look = |json: &str| {
            after(&UiDoc::default(), &format!("{{\"theme\":{json}}}")).spec.current_theme().only()
        };
        let (dark, light) = (Some(Appearance::Dark), Some(Appearance::Light));
        assert_eq!(look(r##"{"canvas":"#0b1020"}"##), dark);
        assert_eq!(look(r##"{"canvas":"#f6efe2","dark":{"accent":"#b4532a"}}"##), light);
        assert_eq!(look(r##"{"light":{"canvas":"#f6efe2"}}"##), light);
        assert_eq!(look(r##"{"accent":"#b4532a"}"##), None, "it is on r3's own backgrounds");
        assert_eq!(look(r##"{"appearance":"dark","accent":"#b4532a"}"##), dark);
        assert_eq!(look(r##"{"light":{"canvas":"#f6efe2"},"dark":{"canvas":"#0b1020"}}"##), None);
        assert_eq!(look(r##"{"canvas":"#f6efe2","dark":{"canvas":"#0b1020"}}"##), None);

        // The missing side is added to what is there, and one canvas takes the other away again.
        let paper = after(&UiDoc::default(), PAPER);
        let both = after(&paper, r##"{"theme":{"dark":{"canvas":"#241f1a","text":"#e8dcc8"}}}"##);
        let theme = both.spec.current_theme();
        assert_eq!(theme.only(), None);
        assert_eq!(theme.canvas_for(Appearance::Light), Some(&Paint::from("#f6efe2")));
        assert_eq!(theme.canvas_for(Appearance::Dark), Some(&Paint::from("#241f1a")));
        let one = after(&both, r##"{"theme":{"canvas":"#0b1020"}}"##);
        assert_eq!(one.spec.current_theme().only(), dark, "what was asked for shows");
        let red = after(&both, r##"{"theme":{"accent":"#b91c1c","text":"#111111"}}"##);
        assert_eq!(red.spec.current_theme().dark.text, None, "so does a color for both");
        // A theme that was only dark for want of a canvas is what its new canvas is.
        let pinned = after(&UiDoc::default(), r#"{"theme":{"appearance":"dark"}}"#);
        assert_eq!(after(&pinned, r##"{"theme":{"canvas":"#f6efe2"}}"##).spec.current_theme().only(), light);

        for wrong in [
            r##"{"theme":{"appearance":"dark","canvas":"#faf6ef"}}"##,
            r##"{"theme":{"dark":{"canvas":"#faf6ef"}}}"##,
        ] {
            let errors = change(wrong).apply_to(&UiDoc::default()).expect_err("a contradiction");
            assert!(errors[0].contains("canvas is a light color"), "{errors:?}");
        }
    }

    #[test]
    fn a_document_from_before_themes_had_names_is_read() {
        let read = |json: &str| {
            read_document(json, BTreeMap::new(), |_| Some("Warm paper theme".to_owned())).unwrap()
        };
        let doc = read(
            r##"{"theme":{"appearance":"light","canvas":"#f6efe2","accent":"#b4532a","textScale":1.1},
                "layout":{"rail":"right"}}"##,
        );
        assert_eq!((names(&doc), current(&doc)), (vec!["Warm paper"], Some("Warm paper")));
        assert_eq!(doc.spec.current_theme().accent, Some(Paint::from("#b4532a")));
        assert_eq!(doc.spec.current_theme().appearance, None, "the canvas says it");
        assert_eq!(doc.spec.layout.text_scale, Some(1.1));
        assert!(doc.spec.layout.rail.is_some());

        // The user had switched to dark, so that this one was put aside. They still see r3's own.
        for aside in [
            r##"{"theme":{"appearance":"dark","light":{"canvas":"#f6efe2"},"radius":14}}"##,
            r##"{"theme":{"appearance":"dark","canvas":"#f6efe2","radius":14}}"##,
        ] {
            let doc = read(aside);
            assert_eq!((names(&doc), current(&doc)), (vec!["Warm paper"], None), "{aside}");
            let theme = &doc.spec.themes["Warm paper"];
            assert_eq!((theme.only(), theme.radius), (Some(Appearance::Light), Some(14.0)));
        }
        // One with both sides was on the one that was picked, which is up to Settings now.
        let both = r##"{"theme":{"appearance":"dark","light":{"canvas":"#f6efe2"},"dark":{"canvas":"#0b1020"}}}"##;
        assert_eq!(read(both).spec.current_theme().only(), None);
        assert!(!read(both).spec.current_theme().canvas_for(Appearance::Dark).is_none());
        // Nothing of a theme is none.
        assert_eq!(read(r#"{"theme":{"textScale":1.1}}"#).spec.theme, None);
        assert!(read(r#"{"theme":{}}"#).is_empty());

        // One written by hand can have a name with it, and one without any is still kept.
        let hand = read(r##"{"theme":{"name":"Sea","canvas":"#0b2530"},"themes":{"Sand":{"radius":3}}}"##);
        assert_eq!((names(&hand), current(&hand)), (vec!["Sand", "Sea"], Some("Sea")));
        let nameless = r##"{"theme":{"canvas":"#0b2530"},"themes":{"My theme":{"radius":3}}}"##;
        let doc = read_document(nameless, BTreeMap::new(), |_| None).unwrap();
        assert_eq!((names(&doc), current(&doc)), (vec!["My theme", "My theme 2"], Some("My theme 2")));
        assert!(read_document(r#"{"theme":"Gone"}"#, BTreeMap::new(), |_| None).is_err());
    }
}
