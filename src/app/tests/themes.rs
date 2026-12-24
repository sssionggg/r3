#![forbid(unsafe_code)]

//! r3's own theme and the ones the user had made: picking, deleting and undoing them, and what is
//! light or dark.

use super::customize::{
    A, B, answer, apply, click, conversation, live, next_message, press, requests_can_be_read,
    restart, runtime, say, scroll_and_click, settle, shell, with_store,
};
use super::harness::{info, says, shows};
use super::*;
use crate::custom::store::tests::TempStore;
use crate::custom::{Custom, demo};

const PAPER: &str = r##"{"name":"Warm paper","theme":{"name":"Warm paper","canvas":"#f6efe2","text":"#3b2f25","accent":"#b4532a","radius":14}}"##;
const NAVY: &str = r##"{"name":"Navy","theme":{"name":"Navy","canvas":"#0b1020","accent":"#7aa2ff"}}"##;
const BOTH: &str = r##"{"name":"Dune","theme":{"name":"Dune","light":{"canvas":"#f3e9d8"},"dark":{"canvas":"#241f1a"}}}"##;

fn back(rt: &Runtime<AppState>) -> rune::Color {
    info(rt, "rail-shell").fill
}

fn in_use(rt: &Runtime<AppState>) -> Option<&str> {
    rt.state.custom.doc.spec.theme.as_deref()
}

fn names(rt: &Runtime<AppState>) -> Vec<&str> {
    rt.state.custom.doc.spec.themes.keys().map(String::as_str).collect()
}

fn customize(rt: &mut Runtime<AppState>) {
    rt.state.open_customize_settings();
    settle(rt);
}

fn switch(rt: &mut Runtime<AppState>) {
    let mods = rune::Mods { cmd: true, shift: true, alt: true, ..rune::Mods::default() };
    press(rt, Key::Command('a'), mods);
}

/// An app on a Mac that is light or dark.
fn on_a_mac(dark: bool) -> Runtime<AppState> {
    let mut rt = runtime(live().0);
    rt.set_system_dark(dark);
    settle(&mut rt);
    rt
}

#[test]
fn a_click_switches_between_themes_and_changes_nothing_else() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    let own = back(&rt);
    apply(&mut rt, PAPER);
    let paper = back(&rt);
    apply(&mut rt, r#"{"name":"Larger","theme":{"textScale":1.2},"layout":{"rail":"right"},"shortcuts":{"cmd+shift+y":"page:usage"}}"#);
    apply(&mut rt, NAVY);
    let navy = back(&rt);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Navy")));
    let all = [own, paper, navy];
    assert!(all.iter().all(|a| all.iter().filter(|b| *b == a).count() == 1), "{all:?}");

    let (layout, shortcuts) = (rt.state.custom.doc.spec.layout.clone(), rt.state.custom.doc.spec.shortcuts.clone());
    let size = |rt: &Runtime<AppState>| info(rt, "settings-theme-new").rect[3];
    customize(&mut rt);
    let tall = size(&rt);
    for (key, fill, dark) in [
        ("settings-theme/Warm paper", paper, false),
        ("settings-theme-own", own, true),
        ("settings-theme/Navy", navy, true),
        ("settings-theme/Warm paper", paper, false),
    ] {
        click(&mut rt, key);
        assert_eq!(back(&rt), fill, "{key}");
        assert_eq!(rt.state.is_dark_theme(), dark, "{key}");
        assert_eq!(rt.state.custom.doc.spec.layout, layout);
        assert_eq!(rt.state.custom.doc.spec.shortcuts, shortcuts);
        assert_eq!(size(&rt), tall, "text is as large as before");
        assert_eq!(names(&rt), ["Navy", "Warm paper"]);
        let label = info(&rt, key).label.unwrap_or_default();
        assert!(label.ends_with("in use"), "{label}");
    }
    assert_eq!(rt.state.custom.history.len(), 3, "picking one isn't a change to undo");

    // It is the one in use when r3 starts again.
    #[inline(never)]
    fn verify_reopen_paper_then_switch_own(store: &TempStore, paper: rune::Color) {
        let (mut rt, _sent) = with_store(store);
        assert_eq!((in_use(&rt), back(&rt)), (Some("Warm paper"), paper));
        assert_eq!(names(&rt), ["Navy", "Warm paper"]);
        customize(&mut rt);
        click(&mut rt, "settings-theme-own");
    }
    #[inline(never)]
    fn verify_reopen_own(store: &TempStore, own: rune::Color) {
        let (rt, _sent) = with_store(store);
        assert_eq!((in_use(&rt), back(&rt), names(&rt).len()), (None, own, 2));
    }
    drop((rt, _sent));
    verify_reopen_paper_then_switch_own(&store, paper);
    verify_reopen_own(&store, own);
}

#[test]
fn a_change_without_a_name_is_only_to_the_theme_in_use() {
    let mut rt = on_a_mac(true);
    apply(&mut rt, PAPER);
    let paper = rt.state.custom.doc.spec.themes["Warm paper"].clone();
    apply(&mut rt, NAVY);
    apply(&mut rt, r##"{"name":"Blacker","theme":{"canvas":"#05070d"}}"##);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Navy")));
    assert_eq!(rt.state.custom.doc.spec.themes["Warm paper"], paper);
    let blacker = back(&rt);
    rt.state.use_theme(Some("Warm paper"));
    settle(&mut rt);
    rt.state.use_theme(Some("Navy"));
    settle(&mut rt);
    assert_eq!(back(&rt), blacker);
}

#[test]
fn undoing_the_change_that_made_a_theme_takes_it_away() {
    let mut rt = on_a_mac(true);
    apply(&mut rt, PAPER);
    let paper = back(&rt);
    apply(&mut rt, NAVY);
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert_eq!((names(&rt), in_use(&rt), back(&rt)), (vec!["Warm paper"], Some("Warm paper"), paper));

    // The theme picked since stays, whatever the change was about.
    apply(&mut rt, NAVY);
    apply(&mut rt, r#"{"name":"Rail","layout":{"rail":"right"}}"#);
    rt.state.use_theme(Some("Warm paper"));
    rt.state.undo_ui_change();
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Warm paper")));
    assert_eq!(rt.state.custom.doc.spec.layout.rail, None);
    rt.state.use_theme(None);
    rt.state.undo_ui_change();
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Warm paper"], None));

    // A tweak is taken back from the theme it was made to.
    rt.state.use_theme(Some("Warm paper"));
    apply(&mut rt, r#"{"name":"Square","theme":{"radius":0}}"#);
    rt.state.undo_ui_change();
    assert_eq!(rt.state.custom.doc.spec.current_theme().radius, Some(14.0));
    assert_eq!(in_use(&rt), Some("Warm paper"));
}

#[test]
fn going_further_back_and_starting_over_keep_the_themes() {
    let mut rt = on_a_mac(true);
    apply(&mut rt, r#"{"name":"Rail","layout":{"rail":"right"}}"#);
    apply(&mut rt, PAPER);
    apply(&mut rt, NAVY);
    let first = rt.state.custom.history[0].id;
    rt.state.restore_before(first);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], None));
    assert_eq!(rt.state.custom.doc.spec.layout.rail, None);
    rt.state.undo_ui_change();
    assert_eq!((in_use(&rt), rt.state.custom.doc.spec.layout.rail.is_some()), (Some("Navy"), true));

    rt.state.open_customize_settings();
    settle(&mut rt);
    scroll_and_click(&mut rt, "custom-reset");
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], None));
    assert!(rt.state.custom.doc.is_plain() && !shows(&rt, "custom-reset"));
    assert!(!shows(&rt, "custom-toggle"), "there is nothing to turn off");
    apply(&mut rt, r#"{"name":"Over","replace":true,"layout":{"chatWidth":900}}"#);
    assert_eq!(names(&rt), ["Navy", "Warm paper"]);
}

#[test]
fn two_themes_on_offer_can_both_be_kept() {
    let (mut state, _sent) = live();
    say(&mut state, "/ui Show me two dark themes");
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::OFFER, false);
    settle(&mut rt);
    click(&mut rt, "ui-change/m1#0/apply");
    let midnight = back(&rt);
    click(&mut rt, "ui-change/m1#1/apply");
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Midnight", "Moss"], Some("Moss")));
    assert_ne!(back(&rt), midnight);
    assert!(says(&rt, "Theme “Moss”"), "the card says which it makes");
    rt.state.use_theme(Some("Midnight"));
    settle(&mut rt);
    assert_eq!(back(&rt), midnight);
}

#[test]
fn a_theme_can_be_deleted_from_its_card_and_brought_back() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    let own = back(&rt);
    apply(&mut rt, PAPER);
    apply(&mut rt, NAVY);
    let navy = back(&rt);
    customize(&mut rt);

    // One that isn't in use.
    click(&mut rt, "settings-theme-delete/Warm paper");
    assert_eq!((names(&rt), in_use(&rt), back(&rt)), (vec!["Navy"], Some("Navy"), navy));
    assert!(!shows(&rt, "settings-theme/Warm paper"));
    click(&mut rt, "settings-theme-undo");
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Navy")));
    assert!(!shows(&rt, "settings-theme-deleted"));

    // The one in use gives way to r3's own, and is in use again after.
    click(&mut rt, "settings-theme-delete/Navy");
    assert_eq!((names(&rt), in_use(&rt), back(&rt)), (vec!["Warm paper"], None, own));
    click(&mut rt, "settings-theme-undo");
    assert_eq!((in_use(&rt), back(&rt)), (Some("Navy"), navy));

    // It stays deleted, and can be brought back later from the history.
    click(&mut rt, "settings-theme-delete/Navy");
    rt.state.close_modals();
    customize(&mut rt);
    assert!(!shows(&rt, "settings-theme-deleted"), "that was a while ago");
    let (mut rt, _sent) = with_store(&store);
    assert_eq!(names(&rt), ["Warm paper"]);
    rt.state.undo_ui_change();
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Navy")));
}

#[test]
fn with_customizations_off_the_cards_say_why_they_do_nothing() {
    let mut rt = on_a_mac(true);
    let own = back(&rt);
    apply(&mut rt, PAPER);
    let paper = back(&rt);
    rt.state.set_customizations_off(true);
    customize(&mut rt);
    assert_eq!(back(&rt), own);
    assert!(info(&rt, "settings-theme-own").label.unwrap_or_default().ends_with("in use"));
    assert!(shows(&rt, "settings-theme-off") && shows(&rt, "settings-theme-mode"));
    click(&mut rt, "settings-theme/Warm paper");
    assert_eq!(back(&rt), own);
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.contains("Warm paper") && notice.contains("off"), "{notice}");

    // r3's own can still be light or dark, and the theme is there once they are on again.
    click(&mut rt, "settings-theme-light");
    assert_ne!(back(&rt), own);
    switch(&mut rt);
    click(&mut rt, "settings-theme-own");
    assert_eq!((back(&rt), in_use(&rt)), (own, Some("Warm paper")));
    click(&mut rt, "settings-theme-turn-on");
    assert_eq!(back(&rt), paper);
    assert!(!shows(&rt, "settings-theme-off"));
}

#[test]
fn light_or_dark_is_only_a_choice_where_a_theme_has_both() {
    for mac in [true, false] {
        let mut rt = on_a_mac(mac);
        customize(&mut rt);
        for json in ["", BOTH] {
            if !json.is_empty() {
                apply(&mut rt, json);
            }
            click(&mut rt, "settings-theme-follow");
            assert_eq!(rt.state.is_dark_theme(), mac, "{json}");
            rt.set_system_dark(!mac);
            settle(&mut rt);
            assert_eq!(rt.state.is_dark_theme(), !mac, "{json}");
            rt.set_system_dark(mac);
            click(&mut rt, "settings-theme-dark");
            assert!(rt.state.is_dark_theme(), "{json}");
            let dark = back(&rt);
            click(&mut rt, "settings-theme-light");
            assert!(!rt.state.is_dark_theme() && back(&rt) != dark, "{json}");
        }
        apply(&mut rt, PAPER);
        assert!(!shows(&rt, "settings-theme-mode"));
        assert!(says(&rt, "“Warm paper” is always light."));
        click(&mut rt, "settings-theme-side");
        assert!(rt.state.custom.ask.text.contains("dark side"), "{}", rt.state.custom.ask.text);
    }
}

#[test]
fn who_always_had_it_dark_or_light_still_does() {
    for dark in [true, false] {
        // Nothing but what an r3 before this one wrote.
        let json = format!(r#"{{"theme_override":{dark}}}"#);
        let persisted: crate::storage::PersistedState = serde_json::from_str(&json).unwrap();
        let mut rt = on_a_mac(!dark);
        rt.state.theme_override = persisted.theme_override;
        rt.state.persisted = persisted;
        settle(&mut rt);
        assert_eq!(rt.state.is_dark_theme(), dark);
        let own = back(&rt);
        assert_eq!(own, crate::ui::theme::t3_kit(dark).c.bg_base, "just as r3 ships");
        customize(&mut rt);

        // A theme with one side is what it is, and r3's own is as they had it when they are back.
        for (json, is_dark) in [(PAPER, false), (NAVY, true)] {
            apply(&mut rt, json);
            assert_eq!(rt.state.is_dark_theme(), is_dark);
            click(&mut rt, "settings-theme-own");
            assert_eq!((rt.state.is_dark_theme(), back(&rt)), (dark, own));
        }
    }
}

#[test]
fn the_shortcut_always_switches_between_light_and_dark() {
    let mut rt = on_a_mac(true);
    // r3's own and a theme with both sides turn around.
    for json in ["", BOTH] {
        if !json.is_empty() {
            apply(&mut rt, json);
        }
        let (dark, name) = (back(&rt), in_use(&rt).map(str::to_owned));
        switch(&mut rt);
        assert!(!rt.state.is_dark_theme() && back(&rt) != dark, "{json}");
        switch(&mut rt);
        assert_eq!((rt.state.is_dark_theme(), back(&rt)), (true, dark), "{json}");
        assert_eq!(in_use(&rt), name.as_deref());
        rt.state.set_theme_override(None);
    }
    rt.state.use_theme(None);
    settle(&mut rt);
    let own = back(&rt);

    // One with a single side makes way for r3's own, and comes back. Three ways to do it.
    for (json, name, mac) in [(PAPER, "Warm paper", true), (NAVY, "Navy", false), (PAPER, "Warm paper", false)] {
        rt.set_system_dark(mac);
        apply(&mut rt, json);
        let (theme, dark) = (back(&rt), rt.state.is_dark_theme());
        for turn in 0..3 {
            let before = rt.state.custom.history.len();
            let flip = |rt: &mut Runtime<AppState>| match turn {
                0 => switch(rt),
                1 => rt.state.run_ui_command(crate::custom::command::Command::ToggleTheme, None),
                _ => rt.state.run_palette_action(PaletteAction::ToggleTheme),
            };
            flip(&mut rt);
            settle(&mut rt);
            assert_eq!((in_use(&rt), rt.state.is_dark_theme()), (None, !dark), "{name} {turn}");
            assert_ne!(back(&rt), theme);
            let notice = rt.state.notice_banner.clone().unwrap_or_default();
            assert!(notice.contains(name), "{notice}");
            flip(&mut rt);
            settle(&mut rt);
            assert_eq!((in_use(&rt), back(&rt)), (Some(name), theme), "{name} {turn}");
            assert_eq!(rt.state.custom.history.len(), before);
        }
        // Whether r3's own is light or dark is as it was before all that.
        assert_eq!(rt.state.theme_override, None, "{name}");
    }
    rt.set_system_dark(true);
    rt.state.use_theme(None);
    settle(&mut rt);
    assert_eq!(back(&rt), own);
    // Having picked r3's own, there is nothing to come back to.
    switch(&mut rt);
    assert_eq!((in_use(&rt), rt.state.is_dark_theme()), (None, false));
}

#[test]
fn a_theme_is_there_again_after_switching_away_and_back() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    let dark = back(&rt);
    say(&mut rt.state, "/ui Warm paper");
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    let paper = back(&rt);
    let items = conversation(&rt);

    // Dark is r3's own look, with everything but the theme as it was asked for.
    switch(&mut rt);
    assert_eq!((rt.state.is_dark_theme(), back(&rt)), (true, dark));
    assert!(!shows(&rt, "toolbar-diff"));

    // It still is when r3 starts again, and so is the way back.
    let kept = serde_json::to_string(&rt.state.persisted).unwrap();
    let (mut rt, _sent) = restart(&store, items);
    rt.state.persisted = serde_json::from_str(&kept).unwrap();
    rt.state.theme_override = rt.state.persisted.theme_override;
    settle(&mut rt);
    assert_eq!(rt.state.custom.disk_errors, Vec::<String>::new());
    assert_eq!(back(&rt), dark);
    assert!(!shows(&rt, "toolbar-diff"));
    switch(&mut rt);
    assert_eq!((rt.state.is_dark_theme(), back(&rt)), (false, paper));

    // A theme that is gone by then isn't waited for.
    switch(&mut rt);
    rt.state.delete_theme("Warm paper");
    switch(&mut rt);
    assert_eq!((in_use(&rt), rt.state.is_dark_theme()), (None, false));
    switch(&mut rt);
    assert_eq!(back(&rt), dark);
}

#[test]
fn a_click_on_a_card_never_writes_over_a_file_that_cant_be_read() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    let own = back(&rt);
    apply(&mut rt, PAPER);
    let paper = back(&rt);
    let mine = "{ half of an edit";
    let file = store.0.root().join("ui.json");
    std::fs::write(&file, mine).unwrap();
    customize(&mut rt);
    for (key, fill) in [("settings-theme-own", own), ("settings-theme/Warm paper", paper)] {
        click(&mut rt, key);
        assert_eq!(back(&rt), fill, "{key} still switches");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), mine);
    }
}

#[test]
fn a_new_theme_starts_with_asking_an_agent() {
    let mut rt = on_a_mac(true);
    customize(&mut rt);
    click(&mut rt, "settings-theme-new");
    assert_eq!(rt.state.custom.ask.text, "A new theme: ");
    assert!(rt.state.custom.ask.focused);
    assert_eq!(rt.state.custom.ask.selected(), "");
    // What the user wrote there is theirs.
    rt.state.custom.ask = TextEdit::new("Hide the rail");
    customize(&mut rt);
    click(&mut rt, "settings-theme-new");
    assert_eq!(rt.state.custom.ask.text, "Hide the rail");

    // Without a server there is nobody to ask, and it says so.
    rt.state.connection = ConnectionState::Disconnected;
    customize(&mut rt);
    assert!(says(&rt, "Needs a server connection"));
    click(&mut rt, "settings-theme-new");
    assert!(!rt.state.custom.ask.focused);
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.contains("Connect to a server first"), "{notice}");
    // Everything else about themes works without one.
    apply(&mut rt, PAPER);
    click(&mut rt, "settings-theme-own");
    click(&mut rt, "settings-theme-light");
    assert!(!rt.state.is_dark_theme());
}

#[test]
fn a_new_theme_brings_the_request_into_view() {
    let mut rt = on_a_mac(true);
    for n in 0..8 {
        apply(&mut rt, &PAPER.replace("Warm paper", &format!("Paper {n}")));
    }
    customize(&mut rt);
    rt.update(|_, tx| tx.scroll_into_view("settings-theme-new"));
    settle(&mut rt);
    let [_, top, _, height] = info(&rt, "settings-content-scroll").rect;
    let in_view = |rt: &Runtime<AppState>| {
        let [_, y, _, h] = info(rt, "custom-ask-input").rect;
        y >= top && y + h <= top + height
    };
    assert!(!in_view(&rt), "the themes fill the page");
    click(&mut rt, "settings-theme-new");
    assert!(rt.state.custom.ask.focused && in_view(&rt));
}

#[test]
fn one_page_has_everything_about_how_r3_looks() {
    let mut rt = on_a_mac(true);
    for words in ["appearance", "dark", "compact", "undo", "permissions"] {
        rt.state.open_modal(ActiveModal::Settings);
        rt.state.settings_search = TextEdit::new(words);
        settle(&mut rt);
        assert!(shows(&rt, "settings-nav-Customize"), "{words}");
    }
    click(&mut rt, "settings-nav-Customize");
    for key in ["custom-ask-input", "settings-theme-own", "settings-theme-mode", "settings-chat-text", "custom-access"] {
        assert!(shows(&rt, key), "{key}");
    }
}

#[test]
fn customize_names_the_theme_and_leaves_it_saved() {
    let mut rt = on_a_mac(true);
    let own = back(&rt);
    apply(&mut rt, PAPER);
    rt.state.open_customize_settings();
    settle(&mut rt);
    assert!(says(&rt, "Warm paper") && says(&rt, "Theme. Light, canvas #f6efe2"));
    let before = rt.state.custom.history.len();
    scroll_and_click(&mut rt, "custom-use-own-theme");
    assert_eq!((names(&rt), in_use(&rt), back(&rt)), (vec!["Warm paper"], None, own));
    assert_eq!(rt.state.custom.history.len(), before);
    assert!(!shows(&rt, "custom-use-own-theme"));
}

#[test]
fn a_request_can_be_read_with_every_theme_that_is_picked() {
    let (mut state, _sent) = live();
    state.select_thread(B.to_owned());
    let mut rt = runtime(state);
    let hard = [
        ("Ghost", r##""colors":{"text":"transparent","textMuted":"#ffffff00","heading":"#00000001"}"##),
        ("Milk", r##""canvas":"#fdf6e3","colors":{"text":"#fdf6e3","card":"#fdf6e3","warning":"#fdf6e3"}"##),
        ("Coal", r##""canvas":"#050505","colors":{"card":"#ffffff","text":"#111111","canvas":"#777777"}"##),
        ("Two", r##""light":{"canvas":"#ffffff","colors":{"card":"#000000"}},"dark":{"canvas":"#000000","colors":{"card":"#ffffff"}}"##),
    ];
    for (name, fields) in hard {
        apply(&mut rt, &format!(r#"{{"theme":{{"name":"{name}",{fields}}}}}"#));
    }
    for (name, _) in hard {
        for dark in [true, false] {
            customize(&mut rt);
            click(&mut rt, &format!("settings-theme/{name}"));
            rt.state.close_modals();
            rt.state.set_theme_override(Some(dark));
            settle(&mut rt);
            requests_can_be_read(&rt, name);
        }
    }
}

#[test]
fn files_from_before_themes_had_names_lose_nothing() {
    let store = TempStore::new();
    let root = store.0.root().to_owned();
    std::fs::create_dir_all(&root).unwrap();
    let cream = r##"{"appearance":"light","canvas":"#f6efe2","accent":"#b4532a","radius":14,"textScale":1.1}"##;
    let square = cream.replace("14", "0");
    let navy = r##"{"appearance":"dark","canvas":"#0b1020","accent":"#7aa2ff"}"##;
    let doc = |theme: &str| format!(r#"{{"spec":{{"theme":{theme},"layout":{{"rail":"right"}}}},"sources":{{}}}}"#);
    let entry = |id: u32, name: &str, before: &str| {
        format!(r#"{{"id":{id},"name":"{name}","at":0,"change":"m{id}#0","before":{before}}}"#)
    };
    let history = [
        entry(1, "Warm paper", r#"{"spec":{"layout":{"rail":"right"}},"sources":{}}"#),
        entry(2, "Square corners", &doc(cream)),
        entry(3, "Navy theme", &doc(&square)),
    ];
    std::fs::write(root.join("history.json"), format!("[{}]", history.join(","))).unwrap();
    std::fs::write(root.join("ui.json"), format!(r#"{{"theme":{navy},"layout":{{"rail":"right"}}}}"#)).unwrap();

    let (mut rt, _sent) = with_store(&store);
    assert_eq!(rt.state.custom.disk_errors, Vec::<String>::new());
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy"], Some("Navy")), "after the change that made it");
    assert_eq!(rt.state.custom.history.len(), 3);
    assert!(rt.state.is_dark_theme());
    // From here on the file has the name in it.
    assert!(!store.0.needs_names());
    let (mut rt2, _sent2) = with_store(&store);
    assert_eq!((names(&rt2), in_use(&rt2)), (vec!["Navy"], Some("Navy")));

    // What the history kept is there as well, with a name from its own time.
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Warm paper"], Some("Warm paper")));
    assert_eq!(rt.state.custom.doc.spec.current_theme().radius, Some(0.0));
    assert_eq!(rt.state.custom.doc.spec.layout.text_scale, Some(1.1));
    rt.state.undo_ui_change();
    assert_eq!(rt.state.custom.doc.spec.current_theme().radius, Some(14.0));
    rt.state.undo_ui_change();
    assert!(rt.state.custom.doc.is_plain() || rt.state.custom.doc.spec.layout.rail.is_some());
    assert!(names(&rt).is_empty());

    // Without a history there is still a theme.
    std::fs::remove_file(root.join("history.json")).unwrap();
    std::fs::write(root.join("ui.json"), format!(r#"{{"theme":{cream}}}"#)).unwrap();
    rt2.state.custom = Custom::new(Some(store.0.clone()));
    settle(&mut rt2);
    assert_eq!((names(&rt2), in_use(&rt2)), (vec!["My theme"], Some("My theme")));
    assert!(!rt2.state.is_dark_theme());
}

#[test]
fn a_shell_can_switch_make_and_undo_themes_too() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    apply(&mut rt, PAPER);
    shell(&store, &["apply", "-"], NAVY);
    rt.state.custom.reread(0);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Navy", "Warm paper"], Some("Navy")));
    // One picked in the window since stays when the shell takes the change back.
    rt.state.use_theme(None);
    shell(&store, &["undo"], "");
    rt.state.custom.reread(0);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Warm paper"], None));
    assert_eq!(rt.state.custom.history.len(), 1);
    shell(&store, &["apply", "-"], r#"{"theme":{"name":"Warm paper"}}"#);
    let said = shell(&store, &["reset"], "");
    assert!(said.contains("Your themes are still"), "{said}");
    // What `show` prints can be applied again.
    let shown = shell(&store, &["show"], "");
    shell(&store, &["undo"], "");
    let used = shell(&store, &["show"], "");
    assert!(used.contains(r#""theme": "Warm paper""#), "{used}");
    shell(&store, &["apply", "-"], &shown);
    shell(&store, &["apply", "-"], &used);
    rt.state.custom.reread(0);
    assert_eq!((names(&rt), in_use(&rt)), (vec!["Warm paper"], Some("Warm paper")));
    assert!(!rt.state.is_dark_theme());
}

#[test]
fn the_agent_is_told_of_the_themes_there_are() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    apply(&mut rt, PAPER);
    apply(&mut rt, BOTH);
    apply(&mut rt, NAVY);
    say(&mut rt.state, "/ui Bigger text");
    let (_, text) = next_message(&sent);
    assert!(text.contains("r3 is dark right now"));
    assert!(text.contains(r#"Saved themes that aren't in use: "Dune" (dark and light), "Warm paper" (light)."#));
    let used = text.split("# In use now").nth(1).unwrap();
    assert!(used.contains(r#""name": "Navy""#) && used.contains("#0b1020"), "{used}");
    assert!(!used.contains("#f6efe2"), "the others go by their names");

    // Only what changed is said again.
    say(&mut rt.state, "/ui Even bigger");
    assert!(!next_message(&sent).1.contains("Saved themes"));
    rt.state.use_theme(None);
    say(&mut rt.state, "/ui And bigger");
    let (_, text) = next_message(&sent);
    assert!(text.contains("r3 looks as it ships") && text.contains(r#""Navy" (dark)"#), "{text}");
}
