#![forbid(unsafe_code)]

//! A thread's terminals as the server lists them, and the scripts a project runs in them.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// One terminal in the server's list of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub thread_id: String,
    pub terminal_id: String,
    /// Where its shell started.
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub status: String,
    /// Its shell runs something right now.
    #[serde(default)]
    pub has_running_subprocess: bool,
    /// What it runs, or its number.
    #[serde(default)]
    pub label: String,
}

impl TerminalSummary {
    pub fn has_ended(&self) -> bool {
        matches!(self.status.as_str(), "exited" | "error")
    }

    /// Whether its shell waits for a command.
    pub fn is_idle(&self) -> bool {
        self.status == "running" && !self.has_running_subprocess
    }
}

/// What `subscribeTerminalMetadata` sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalListNews {
    All(Vec<TerminalSummary>),
    Changed(TerminalSummary),
    Gone { thread_id: String, terminal_id: String },
}

impl TerminalListNews {
    pub fn from_wire(val: &Value) -> Option<Self> {
        let summary = |val: &Value| serde_json::from_value::<TerminalSummary>(val.clone()).ok();
        match val.get("type")?.as_str()? {
            "snapshot" => {
                let all = val.get("terminals")?.as_array()?;
                Some(Self::All(all.iter().filter_map(summary).collect()))
            }
            "upsert" => summary(val.get("terminal")?).map(Self::Changed),
            "remove" => Some(Self::Gone {
                thread_id: val.get("threadId")?.as_str()?.to_owned(),
                terminal_id: val.get("terminalId")?.as_str()?.to_owned(),
            }),
            _ => None,
        }
    }
}

/// The number in an id like `term-3`, which is also what its name says.
pub fn terminal_number(id: &str) -> Option<u32> {
    let digits = id.strip_prefix("term-")?;
    let digits = digits.split_once('-').map_or(digits, |(number, _)| number);
    digits.parse().ok().filter(|n| *n > 0)
}

/// What a terminal is called until the server names it.
pub fn terminal_label(id: &str) -> String {
    terminal_number(id).map_or_else(|| "Terminal".to_owned(), |n| format!("Terminal {n}"))
}

/// A command that a project keeps for its threads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScript {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub icon: String,
    /// The server runs it by itself in every new worktree.
    #[serde(default)]
    pub run_on_worktree_create: bool,
    /// The server stops it when the thread is settled.
    #[serde(default)]
    pub stop_on_settle: Option<bool>,
    /// The site that it serves.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Whether that site opens when it runs.
    #[serde(default)]
    pub auto_open_preview: Option<bool>,
}

impl ProjectScript {
    /// What a terminal takes to run it. Strips dangerous control bytes (such as ESC/NUL), keeps
    /// the leading space to stay out of shell history, and turns line breaks into Enter.
    pub fn terminal_input(&self) -> String {
        let clean: String = self
            .command
            .trim_end()
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            .collect();
        format!(" {}\r", clean.replace("\r\n", "\r").replace('\n', "\r"))
    }
}

fn scripts_in(val: &Value) -> Option<Vec<ProjectScript>> {
    let read = |script: &Value| serde_json::from_value::<ProjectScript>(script.clone()).ok();
    let scripts = val.as_array()?.iter().filter_map(read);
    Some(scripts.filter(|s| !s.id.is_empty() && !s.command.trim().is_empty()).collect())
}

/// Reads a project's own scripts, leaving out those this version doesn't know how to read.
pub fn read_scripts<'de, D: Deserializer<'de>>(
    from: D,
) -> Result<Box<[ProjectScript]>, D::Error> {
    Value::deserialize(from).map(|val| scripts_in(&val).unwrap_or_default().into_boxed_slice())
}

/// Where the server's settings keep the scripts of all projects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptSettings {
    /// For projects without scripts of their own.
    defaults: Vec<ProjectScript>,
    /// Projects no longer keep scripts themselves.
    folded: bool,
    by_project: HashMap<String, Vec<ProjectScript>>,
    /// How older servers keep them. `None` asks for the defaults.
    by_project_before: HashMap<String, Option<Vec<ProjectScript>>>,
}

impl ScriptSettings {
    pub fn from_settings(settings: &Value) -> Self {
        let projects = |key: &str| settings.get(key).and_then(Value::as_object).into_iter().flatten();
        Self {
            defaults: settings.get("defaultProjectScripts").and_then(scripts_in).unwrap_or_default(),
            folded: settings.get("projectSettingsFolded").and_then(Value::as_bool).unwrap_or(false),
            by_project: projects("projectSettingsOverrides")
                .filter_map(|(id, own)| {
                    Some((id.clone(), own.get("defaultProjectScripts").and_then(scripts_in)?))
                })
                .collect(),
            by_project_before: projects("projectScriptOverrides")
                .filter(|(_, own)| own.is_null() || own.is_array())
                .map(|(id, own)| (id.clone(), scripts_in(own)))
                .collect(),
        }
    }

    /// The scripts of a project, `own` being those that came with it.
    pub fn scripts_of<'a>(&'a self, project: &str, own: &'a [ProjectScript]) -> &'a [ProjectScript] {
        if let Some(scripts) = self.by_project.get(project) {
            return scripts;
        }
        if self.folded {
            return &self.defaults;
        }
        match self.by_project_before.get(project) {
            Some(Some(scripts)) => scripts,
            None if !own.is_empty() => own,
            _ => &self.defaults,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn names(scripts: &[ProjectScript]) -> Vec<&str> {
        scripts.iter().map(|s| s.name.as_str()).collect()
    }

    fn script(name: &str) -> Value {
        json!({ "id": name, "name": name, "command": format!("run {name}"), "icon": "play",
                "runOnWorktreeCreate": false })
    }

    #[test]
    fn a_project_s_scripts_come_from_where_the_server_keeps_them() {
        let own = scripts_in(&json!([script("own")])).unwrap();
        let settings = |val: Value| ScriptSettings::from_settings(&val);

        let none = settings(json!({}));
        assert_eq!(names(none.scripts_of("p", &own)), ["own"]);
        assert!(none.scripts_of("p", &[]).is_empty());

        let old = settings(json!({
            "defaultProjectScripts": [script("default")],
            "projectScriptOverrides": { "null": null, "some": [script("before")], "empty": [] },
        }));
        assert_eq!(names(old.scripts_of("p", &own)), ["own"]);
        assert_eq!(names(old.scripts_of("p", &[])), ["default"]);
        assert_eq!(names(old.scripts_of("null", &own)), ["default"]);
        assert_eq!(names(old.scripts_of("some", &own)), ["before"]);
        assert!(old.scripts_of("empty", &own).is_empty(), "the user took them all away");

        let folded = settings(json!({
            "defaultProjectScripts": [script("default")],
            "projectSettingsFolded": true,
            "projectScriptOverrides": { "p": [script("before")] },
            "projectSettingsOverrides": {
                "own": { "defaultProjectScripts": [script("new")] },
                "other": { "defaultModel": "x" },
            },
        }));
        assert_eq!(names(folded.scripts_of("p", &own)), ["default"]);
        assert_eq!(names(folded.scripts_of("own", &own)), ["new"]);
        assert_eq!(names(folded.scripts_of("other", &own)), ["default"]);
    }

    #[test]
    fn a_script_that_can_t_be_read_doesn_t_hide_the_others() {
        let val = json!([{ "name": "no id" }, script("fine"), { "id": "e", "name": "e", "command": " " }, 7]);
        assert_eq!(names(&scripts_in(&val).unwrap()), ["fine"]);
    }

    #[test]
    fn a_script_is_typed_line_by_line() {
        let run = |command: &str| {
            ProjectScript { command: command.to_owned(), ..ProjectScript::default() }.terminal_input()
        };
        assert_eq!(run("npm run dev"), " npm run dev\r");
        assert_eq!(run("cd web\r\nnpm i\nnpm test\n"), " cd web\rnpm i\rnpm test\r");
        assert_eq!(run("echo \u{001b}[31mhi\u{0000}\tthere"), " echo [31mhi\tthere\r");
    }

    #[test]
    fn terminals_have_their_number_as_name() {
        assert_eq!(terminal_number("term-12"), Some(12));
        assert_eq!(terminal_number("term-3-9f0c"), Some(3));
        assert_eq!(terminal_number("term-setup-1"), None);
        assert_eq!(terminal_label("term-2"), "Terminal 2");
        assert_eq!(terminal_label("setup"), "Terminal");
    }

    #[test]
    fn the_list_is_read_event_by_event() {
        let one = json!({ "threadId": "t", "terminalId": "term-1", "cwd": "/repo", "worktreePath": null,
            "status": "running", "pid": 7, "exitCode": null, "exitSignal": null,
            "hasRunningSubprocess": true, "label": "npm run dev", "updatedAt": "2026-01-01T00:00:00Z" });
        let Some(TerminalListNews::All(all)) =
            TerminalListNews::from_wire(&json!({ "type": "snapshot", "terminals": [one, { "bad": 1 }] }))
        else {
            panic!("no list")
        };
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].label, "npm run dev");
        assert!(!all[0].is_idle() && !all[0].has_ended());
        assert_eq!(
            TerminalListNews::from_wire(&json!({ "type": "remove", "threadId": "t", "terminalId": "x" })),
            Some(TerminalListNews::Gone { thread_id: "t".into(), terminal_id: "x".into() })
        );
        assert_eq!(TerminalListNews::from_wire(&json!({ "type": "later" })), None);
    }
}
