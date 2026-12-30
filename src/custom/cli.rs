#![forbid(unsafe_code)]

//! `r3 ui …`: customizing r3 from a shell, for people and for agents on this machine. A running
//! r3 follows what these write.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::PathBuf;

use super::fences::{CONTEXT_CLOSE, find_changes};
use super::guide::guide;
use super::spec::{Change, UiDoc};
use super::store::{Store, pretty, record};
use crate::protocol::epoch_secs_now;
use crate::ui::custom::panels::Panels;
use crate::ui::custom::screen::{MAP, news};

const HELP: &str = "\
Usage: r3 ui <command>

  guide           What a customization can say, written for an agent
  show            What is in use now
  path            Where the files are
  check [file]    Say what is wrong with a change, without applying it
  apply [file]    Apply a change; a running r3 shows it at once
  undo            Go back to before the last change
  off, on         Look as r3 ships for now, and stop doing so
  reset           Look as r3 ships again (undo brings the customizations back).
                  Themes stay in Settings > Customize

`check` and `apply` read a file or, without one or with -, their input: a JSON
patch, or text with ```r3-ui and ```r3-panel blocks. Without any input, `check`
looks at the files in use.
";

/// Runs `r3 ui` with `args` after it. Returns what to exit with.
pub fn run(args: &[String]) -> i32 {
    let Some(store) = Store::default_place() else {
        eprintln!("r3 has no folder to keep customizations in.");
        return 1;
    };
    let read = |path: Option<&String>| -> Result<String, String> {
        match path.map(String::as_str) {
            None | Some("-") => {
                let mut words = String::new();
                std::io::stdin().read_to_string(&mut words).map_err(|e| e.to_string())?;
                Ok(words)
            }
            Some(path) => std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}")),
        }
    };
    match command(&store, args, read) {
        Ok(words) => {
            print!("{words}");
            0
        }
        Err(errors) => {
            for error in errors {
                eprintln!("{error}");
            }
            1
        }
    }
}

pub fn command(
    store: &Store,
    args: &[String],
    read: impl Fn(Option<&String>) -> Result<String, String>,
) -> Result<String, Vec<String>> {
    let one = |e: String| vec![e];
    match args.first().map(String::as_str) {
        Some("guide") => Ok(format!(
            "{}\n## Elements\n\nKeys of r3's elements, each inside the one it is indented under. \
             `*` stands for an id.\n\n```\n{}\n```\n",
            guide(),
            news(MAP, &mut HashSet::new())
        )),
        Some("path") => Ok(format!("{}\n", store.root().display())),
        Some("show") => {
            let doc = store.read_doc()?;
            let mut out = pretty(&doc.spec);
            for (id, source) in &doc.sources {
                out.push_str(&format!("\n// panels/{id}.js\n{}\n", source.trim_end()));
            }
            if store.is_off() {
                out.push_str("\nCustomizations are turned off for now.\n");
            }
            Ok(out)
        }
        Some("check") if args.len() == 1 && std::io::IsTerminal::is_terminal(&std::io::stdin()) => {
            let doc = store.read_doc()?;
            Panels::default().check(&doc)?;
            Ok("The files in use are fine.\n".to_owned())
        }
        Some(verb @ ("check" | "apply")) => {
            let words = read(args.get(1)).map_err(one)?;
            let mut doc = store.read_doc()?;
            let (mut names, mut kept) = (Vec::new(), Vec::new());
            for change in changes_in(&words).map_err(one)? {
                let next = change.apply_to(&doc)?;
                Panels::default().check(&next)?;
                let name =
                    if change.name.is_empty() { "Untitled change".to_owned() } else { change.name };
                if verb == "apply" {
                    kept.extend(adopt(store, &mut doc, next, &name).map_err(one)?);
                } else {
                    doc = next;
                }
                names.push(name);
            }
            if verb == "apply" && store.is_off() {
                store.set_off(false).map_err(one)?;
            }
            let done = if verb == "apply" { "Applied" } else { "Nothing is wrong with" };
            let words: String = names.iter().map(|name| format!("{done} “{name}”.\n")).collect();
            Ok(words + &kept_words(&kept))
        }
        Some("undo") => {
            let mut history = store.read_history();
            let Some(entry) = history.pop() else {
                return Err(one("There is nothing to undo.".to_owned()));
            };
            let (now, before) = match store.read_doc() {
                Ok(now) => (now.clone(), entry.undone(&now)),
                Err(_) => (UiDoc::default(), entry.before.clone()),
            };
            before.validate().map_err(|errs| {
                errs.into_iter()
                    .map(|why| format!("Couldn’t undo “{}”: {why}", entry.name))
                    .collect::<Vec<_>>()
            })?;
            let kept = store.write_doc(&now, &before).map_err(one)?;
            store.write_history(&mut history);
            Ok(format!("Undid “{}”.\n{}", entry.name, kept_words(&kept)))
        }
        Some("reset") => {
            let mut doc = in_files(store);
            let plain = doc.plain();
            let kept = adopt(store, &mut doc, plain, "Back to r3 as it ships").map_err(one)?;
            let words = "r3 looks as it ships. `r3 ui undo` brings your customizations back.\n";
            let themes = match doc.spec.themes.len() {
                0 => "",
                _ => "Your themes are still in Settings > Customize.\n",
            };
            Ok(format!("{words}{themes}{}", kept_words(&kept)))
        }
        Some("off") => store.set_off(true).map_err(one).map(|()| String::new()),
        Some("on") => store.set_off(false).map_err(one).map(|()| String::new()),
        Some("help" | "--help" | "-h") => Ok(HELP.to_owned()),
        None => Err(one(HELP.to_owned())),
        Some(other) => Err(vec![format!("r3 ui has no command \"{other}\"."), HELP.to_owned()]),
    }
}

/// The changes in `words`, which are a patch or a message with blocks in it.
fn changes_in(words: &str) -> Result<Vec<Change>, String> {
    let words = words.rsplit(CONTEXT_CLOSE).next().unwrap_or(words);
    if words.trim_start().starts_with('{') {
        return Change::parse(words).map(|c| vec![c]);
    }
    let found = find_changes(words);
    if found.is_empty() {
        return Err("There is no change in that: no JSON object and no ```r3-ui block.".to_owned());
    }
    found
        .into_iter()
        .map(|one| if one.closed { one.change } else { Err("A block never ends.".to_owned()) })
        .collect()
}

/// What is in the files, which is nothing as far as r3 can tell when it can't read them.
fn in_files(store: &Store) -> UiDoc {
    store.read_doc().unwrap_or_default()
}

fn kept_words(kept: &[PathBuf]) -> String {
    let line = |path: &PathBuf| format!("What was edited by hand is kept in {}.\n", path.display());
    kept.iter().map(line).collect()
}

fn adopt(store: &Store, doc: &mut UiDoc, next: UiDoc, name: &str) -> Result<Vec<PathBuf>, String> {
    if *doc == next && store.read_doc().is_ok() {
        return Ok(Vec::new());
    }
    let kept = store.write_doc(doc, &next)?;
    let mut history = store.read_history();
    let before = std::mem::replace(doc, next);
    record(&mut history, name, epoch_secs_now(), None, before, doc);
    store.write_history(&mut history);
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::store::tests::TempStore;

    fn ui(store: &Store, args: &[&str], input: &str) -> Result<String, Vec<String>> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        command(store, &args, |_| Ok(input.to_owned()))
    }

    #[test]
    fn a_change_can_be_checked_applied_and_undone() {
        let store = TempStore::new();
        let patch = r##"{"name":"Blue","theme":{"accent":"#2563eb"}}"##;
        assert_eq!(ui(&store.0, &["check", "-"], patch).unwrap(), "Nothing is wrong with “Blue”.\n");
        assert_eq!(store.0.read_doc(), Ok(UiDoc::default()), "checking changes nothing");
        ui(&store.0, &["off"], "").unwrap();
        assert_eq!(ui(&store.0, &["apply", "-"], patch).unwrap(), "Applied “Blue”.\n");
        assert!(!store.0.is_off(), "what was asked for shows");
        assert!(store.0.read_doc().unwrap().spec.current_theme().accent.is_some());
        assert_eq!(ui(&store.0, &["undo"], "").unwrap(), "Undid “Blue”.\n");
        assert_eq!(store.0.read_doc(), Ok(UiDoc::default()));
        assert!(ui(&store.0, &["undo"], "").is_err());
    }

    #[test]
    fn mistakes_are_told_and_nothing_is_written() {
        let store = TempStore::new();
        for (words, why) in [
            ("hello", "no JSON object"),
            (r#"{"theme":{"canvas":"nope"}}"#, "not a color"),
            ("```r3-ui\n{}", "never ends"),
            (
                "```r3-ui\n{\"panels\":{\"a\":{\"place\":\"statusbar\"}}}\n```\n```r3-panel a\nthrow new Error(\"boom\")\n```",
                "boom",
            ),
        ] {
            let errors = ui(&store.0, &["apply", "-"], words).expect_err(words);
            assert!(errors.join("\n").contains(why), "{why}: {errors:?}");
        }
        assert_eq!(store.0.read_doc(), Ok(UiDoc::default()));
        assert!(ui(&store.0, &["fly"], "").is_err());
    }

    #[test]
    fn reset_can_be_undone() {
        let store = TempStore::new();
        ui(&store.0, &["apply", "-"], r#"{"theme":{"radius":0}}"#).unwrap();
        ui(&store.0, &["reset"], "").unwrap();
        assert!(store.0.read_doc().unwrap().is_plain());
        ui(&store.0, &["undo"], "").unwrap();
        assert_eq!(store.0.read_doc().unwrap().spec.current_theme().radius, Some(0.0));
    }

    #[test]
    fn cli_undo_rejects_tampered_history_traversal() {
        let base = std::env::temp_dir().join(format!("r3-cli-undo-{}", uuid::Uuid::new_v4()));
        let ui_root = base.join("ui");
        std::fs::create_dir_all(ui_root.join("panels")).unwrap();
        let store = Store::at(ui_root.clone());
        let tampered = serde_json::json!([{
            "id": 1,
            "name": "evil",
            "at": 1,
            "before": {
                "spec": { "panels": { "../../escaped": { "place": "statusbar" } } },
                "sources": { "../../escaped": "// evil" }
            }
        }]);
        crate::storage::write_private_atomic(
            &ui_root.join("history.json"),
            tampered.to_string().as_bytes(),
        )
        .unwrap();

        let errs = ui(&store, &["undo"], "").expect_err("invalid history entry must fail");
        assert!(
            errs.join("\n").contains("Couldn’t undo “evil”"),
            "must report validation failure naming entry: {errs:?}"
        );
        assert!(!base.join("escaped.js").exists());
        assert_eq!(store.read_history().len(), 1, "failed undo must leave history intact");
        let _ = std::fs::remove_dir_all(&base);
    }
}
