#![forbid(unsafe_code)]

//! What a panel may do besides drawing: act on threads and pull requests, and reach websites.
//!
//! r3 asks before each, until the user says not to: for one panel and one kind of thing, or for
//! all of them. The answers are kept with r3's own settings, not with the customizations, so
//! nothing an agent writes in a reply can change them.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Something a panel asks r3 to do for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Thread { id: String, what: ThreadAction },
    /// A new thread, in the project r3 would pick when none is named.
    Start { project: Option<String>, text: String },
    PullRequest { url: String, what: PrAction },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadAction {
    Send(String),
    Stop,
    Settle(bool),
    Pin(bool),
    /// Until one of [`SNOOZES`], or awake again.
    Snooze(Option<String>),
    Archive,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrAction {
    Merge,
    Approve,
}

/// How long a thread can be put aside for.
pub const SNOOZES: [&str; 4] = ["1h", "3h", "tomorrow", "week"];

/// The kinds of actions, and what they are in words. A website is a kind of its own.
const KINDS: [(&str, &str); 7] = [
    ("send-messages", "send messages to agents"),
    ("start-threads", "start threads"),
    ("stop-agents", "stop agents"),
    ("organize-threads", "settle, pin, snooze and archive threads"),
    (DELETE, "delete threads"),
    ("merge-pull-requests", "merge pull requests"),
    ("approve-pull-requests", "approve pull requests"),
];
const DELETE: &str = "delete-threads";

impl Action {
    /// What the user allows when they allow this from now on.
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Thread { what, .. } => match what {
                ThreadAction::Send(_) => "send-messages",
                ThreadAction::Stop => "stop-agents",
                ThreadAction::Settle(_)
                | ThreadAction::Pin(_)
                | ThreadAction::Snooze(_)
                | ThreadAction::Archive => "organize-threads",
                ThreadAction::Delete => DELETE,
            },
            Action::Start { .. } => "start-threads",
            Action::PullRequest { what: PrAction::Merge, .. } => "merge-pull-requests",
            Action::PullRequest { what: PrAction::Approve, .. } => "approve-pull-requests",
        }
    }

    /// Whether this does the same to another thread as `other`, so that one question can cover
    /// both.
    pub fn goes_with(&self, other: &Action) -> bool {
        matches!((self, other), (Action::Thread { what: a, .. }, Action::Thread { what: b, .. }) if a == b)
    }
}

/// Whether r3 offers to stop asking about `what`. What can't be brought back is asked every time,
/// unless panels have full access.
pub fn can_be_kept(what: &str) -> bool {
    what != DELETE
}

/// Prefix distinguishing browser-opening grants (`open:https://...`) from background `fetch`
/// grants (`https://...`) so approving a link never silently grants HTTP fetch access.
pub const OPEN_PREFIX: &str = "open:";

/// Permission key for opening pages at `site` in the user's browser.
pub fn open_permission(site: &str) -> String {
    format!("{OPEN_PREFIX}{site}")
}

/// Whether `what` grants background HTTP `fetch` access to an origin (as opposed to an action or
/// browser-open permission).
pub fn is_fetch_site(what: &str) -> bool {
    what.starts_with("https://") || what.starts_with("http://")
}

/// What `what` lets a panel do: "merge pull requests", "connect to api.weather.gov",
/// or "open example.com in your browser".
pub fn in_words(what: &str) -> String {
    if let Some(site) = what.strip_prefix(OPEN_PREFIX) {
        return format!("open {} in your browser", site_name(site));
    }
    match KINDS.iter().find(|(kind, _)| *kind == what) {
        Some((_, words)) => (*words).to_owned(),
        None => format!("connect to {}", site_name(what)),
    }
}

/// A site as people write it. One without encryption keeps its `http://`, since that matters.
pub fn site_name(site: &str) -> &str {
    site.strip_prefix("https://").unwrap_or(site)
}

/// Tells the code of one panel from any other.
pub fn fingerprint(source: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, source.as_bytes());
    digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The user's standing answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    /// Panels do what they like without asking.
    pub full_access: bool,
    /// By panel: the kinds of actions and the sites it doesn't have to ask about.
    pub always: BTreeMap<String, BTreeSet<String>>,
    /// By panel: the [`fingerprint`] of the code those answers were about. Other code asks again.
    pub code: BTreeMap<String, String>,
}

impl Permissions {
    pub fn allow(&self, panel: &str, code: &str, what: &str) -> bool {
        self.full_access
            || self.code.get(panel).is_some_and(|known| known == code)
                && self.always.get(panel).is_some_and(|kept| kept.contains(what))
    }

    pub fn keep(&mut self, panel: &str, code: &str, what: &str) {
        self.follow_code(panel, Some(code));
        self.code.insert(panel.to_owned(), code.to_owned());
        self.always.entry(panel.to_owned()).or_default().insert(what.to_owned());
    }

    /// Forgets what the user said about other code than `code`, which is what the panel runs now if
    /// it is still there. Returns whether there was anything.
    pub fn follow_code(&mut self, panel: &str, code: Option<&str>) -> bool {
        if code.is_some() && self.code.get(panel).map(String::as_str) == code {
            return false;
        }
        let known = self.code.remove(panel).is_some();
        self.always.remove(panel).is_some() || known
    }

    /// Forgets the answers about code that no panel runs any more, going by `code`, which gives the
    /// fingerprint of what a panel runs. Returns whether there were any.
    pub fn follow(&mut self, code: impl Fn(&str) -> Option<String>) -> bool {
        let panels: BTreeSet<String> = self.always.keys().chain(self.code.keys()).cloned().collect();
        let gone = panels.iter().filter(|panel| self.follow_code(panel, code(panel).as_deref()));
        gone.count() > 0
    }

    /// Returns whether there was such an answer.
    pub fn forget(&mut self, panel: &str, what: &str) -> bool {
        let Some(kept) = self.always.get_mut(panel) else { return false };
        let was_there = kept.remove(what);
        if kept.is_empty() {
            self.always.remove(panel);
            self.code.remove(panel);
        }
        was_there
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_answer_is_for_one_panel_and_one_thing() {
        let mut p = Permissions::default();
        p.keep("standup", "s1", "merge-pull-requests");
        p.keep("weather", "w1", "https://api.weather.gov");
        assert!(p.allow("standup", "s1", "merge-pull-requests"));
        assert!(!p.allow("standup", "s1", "approve-pull-requests"));
        assert!(!p.allow("weather", "w1", "merge-pull-requests"));
        assert!(p.allow("weather", "w1", "https://api.weather.gov"));
        assert!(!p.allow("weather", "w1", "http://api.weather.gov"), "not without encryption");
        p.forget("standup", "merge-pull-requests");
        assert!(!p.allow("standup", "s1", "merge-pull-requests"));
        assert!(!p.always.contains_key("standup") && !p.code.contains_key("standup"));
        p.full_access = true;
        assert!(p.allow("anything", "", "delete-threads"));
    }

    #[test]
    fn a_kept_answer_is_for_the_code_it_was_given_for() {
        let (old, new) = (fingerprint("a()"), fingerprint("a();b()"));
        assert_eq!(old.len(), 64);
        let mut p = Permissions::default();
        p.keep("standup", &old, "merge-pull-requests");
        assert!(!p.allow("standup", &new, "merge-pull-requests"));
        // An answer about the new code brings none of the old ones back.
        p.keep("standup", &new, "send-messages");
        assert!(p.allow("standup", &new, "send-messages"));
        for code in [&old, &new] {
            assert!(!p.allow("standup", code, "merge-pull-requests"));
        }
        assert!(!p.follow_code("standup", Some(&new)) && p.follow_code("standup", None));
        assert_eq!(p, Permissions::default());
        // Answers from before r3 noted the code are no answers.
        let old: Permissions = serde_json::from_str(r#"{"always":{"a":["send-messages"]}}"#).unwrap();
        assert!(!old.allow("a", "", "send-messages"));
        for code in [None, Some(new)] {
            let mut old = old.clone();
            assert!(old.follow(|_| code.clone()) && old == Permissions::default());
        }
    }

    #[test]
    fn every_kind_has_words() {
        let thread = |what| Action::Thread { id: "t".to_owned(), what };
        let pr = |what| Action::PullRequest { url: "u".to_owned(), what };
        for action in [
            thread(ThreadAction::Send("hi".to_owned())),
            thread(ThreadAction::Stop),
            thread(ThreadAction::Settle(true)),
            thread(ThreadAction::Pin(true)),
            thread(ThreadAction::Snooze(None)),
            thread(ThreadAction::Archive),
            thread(ThreadAction::Delete),
            Action::Start { project: None, text: "hi".to_owned() },
            pr(PrAction::Merge),
            pr(PrAction::Approve),
        ] {
            assert!(!in_words(action.kind()).starts_with("connect"), "{action:?}");
        }
        assert_eq!(in_words("https://api.weather.gov"), "connect to api.weather.gov");
        assert_eq!(in_words("http://localhost:3000"), "connect to http://localhost:3000");
        assert!(!can_be_kept("delete-threads") && can_be_kept("https://a.b"));
    }

    #[test]
    fn one_question_covers_the_same_thing_for_many_threads_only() {
        let thread = |id: &str, what| Action::Thread { id: id.to_owned(), what };
        let archive = thread("a", ThreadAction::Archive);
        assert!(archive.goes_with(&thread("b", ThreadAction::Archive)));
        assert!(!archive.goes_with(&thread("b", ThreadAction::Delete)));
        let send = |words: &str| thread("a", ThreadAction::Send(words.to_owned()));
        assert!(send("go on").goes_with(&send("go on")) && !send("go on").goes_with(&send("stop")));
        let merge = Action::PullRequest { url: "u".to_owned(), what: PrAction::Merge };
        assert!(!merge.goes_with(&merge.clone()), "each of these has facts of its own");
    }
}
