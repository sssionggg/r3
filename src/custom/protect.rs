#![forbid(unsafe_code)]

//! What a customization can't touch. An agent's reply can be steered by whatever it read, so the
//! places where the user is asked for a decision or a secret look and work as r3 made them, and
//! the way back to r3's own look is always there.

use super::pattern::matches;

/// Elements that ask the user for something, tell them what is about to happen, or lead back.
/// Rules skip them and everything inside, and nothing that holds one can be hidden.
const PROTECTED: &[(&str, &str)] = &[
    ("settings", SETTINGS),
    ("settings-*", SETTINGS),
    ("custom-*", "it is where customizations are undone"),
    ("ui-change/*", "it is where customizations are undone"),
    ("ui-preview-bar", "it is where customizations are undone"),
    ("ui-preview-*", "it is where customizations are undone"),
    ("connect-*", TRUST),
    ("cloud-*", TRUST),
    ("peer-link-*", TRUST),
    ("link-several-*", TRUST),
    ("draft-hero-env-*", TRUST),
    ("ssh-password-*", TRUST),
    ("identity-mismatch-callout", TRUST),
    ("trust-mismatch-btn", TRUST),
    ("approval-*", ASKS),
    ("request/*", ASKS),
    ("request-*", ASKS),
    ("question/*", ASKS),
    ("qopt/*", ASKS),
    ("review-request/*", ASKS),
    ("submit-answers/*", ASKS),
    ("review-command", ASKS),
    ("approvals-inbox*", ASKS),
    ("master-needs-you*", ASKS),
    ("master-ask*", ASKS),
    ("master-home-env-pill", TRUST),
    ("master-reply-*", TRUST),
    ("master-sheet-reply*", TRUST),
    ("master-launch-*", ACCESS),
    ("master-working-stop/*", ASKS),
    ("master-event-impl/*", ASKS),
    ("master-batch-settle/*", ASKS),
    ("master-custom-cta/*", ASKS),
    ("master-custom-open/*", ASKS),
    ("hub-needs*", ASKS),
    ("hub-ask*", ASKS),
    ("hub-to*", TRUST),
    ("hub-env-pill*", TRUST),
    ("hub-event-action/*", ASKS),
    ("hub-event-resolve", ASKS),
    ("hub-event-reopen", ASKS),
    ("hub-event-dismiss", ASKS),
    ("hub-event-route*", ACCESS),
    ("hub-source-route/*", ACCESS),
    ("hub-test-run", ASKS),
    ("hub-test-json", ASKS),
    ("nav-server-menu*", TRUST),
    ("nav-server-list", TRUST),
    ("nav-server-item/*", TRUST),
    ("nav-server-set-home/*", TRUST),
    ("nav-server-add", TRUST),
    ("github-setup*", TRUST),
    ("onboard-github*", TRUST),
    ("source-secret*", TRUST),
    ("source-rule*", ACCESS),
    ("child-approval/*", ASKS),
    ("subagent-asks/*", ASKS),
    ("child-thread-approvals-banner", ASKS),
    ("composer-user-input-panel", ASKS),
    ("composer-ui-submit", ASKS),
    ("secret-*", ASKS),
    ("feedback-*", ASKS),
    ("wf-q-*", ASKS),
    ("wf-choice/*", ASKS),
    ("wf-reason-*", ASKS),
    ("wf-defs-panel", ACCESS),
    ("wf-def-*", ACCESS),
    ("confirm-*", ASKS),
    ("snooze-until*", ASKS),
    ("new-group*", ASKS),
    ("file-changed-on-disk", ASKS),
    ("terminal-end-*", ASKS),
    ("terminal-link", TRUST),
    ("toolbar-run-script", ASKS),
    ("toolbar-scripts*", ASKS),
    ("cb-run/*", ASKS),
    ("git-commit-btn", ASKS),
    ("git-push-btn", ASKS),
    ("git-pr-btn", ASKS),
    ("browser-dialog*", ASKS),
    ("browser-files*", ASKS),
    ("browser-file*", ASKS),
    ("browser-download*", ASKS),
    ("browser-control*", ASKS),
    ("browser-address", TRUST),
    ("browser-setup-command", TRUST),
    ("browser-setup-copy", TRUST),
    ("worktree-setup-recovery", ASKS),
    ("inspector-guest-*", TRUST),
    ("inspector-tools-card", ACCESS),
    ("inspector-mcp*", ACCESS),
    ("composer-esc-stop-hint", ASKS),
    ("run-stop/*", ASKS),
    ("bg-work-stop/*", ASKS),
    ("handoff-*", ASKS),
    ("host-pressure-*", "it reports a problem"),
    ("banner-*", "it reports a problem"),
    ("floating-toast-stack", "it reports a problem"),
    ("notifications-*", "it reports a problem"),
    ("quit-hold-overlay", ASKS),
    ("composer-runtime-mode", ACCESS),
    ("side-chat-perm/*", ACCESS),
    ("picker-permissions-*", ACCESS),
    ("sc-picker-permissions-*", ACCESS),
    ("perm-*", ACCESS),
    ("sc-perm-*", ACCESS),
    ("draft-hero-runtime-toggle", ACCESS),
    ("thr-runtime", ACCESS),
    ("sched-new-workspace", ACCESS),
    ("sched-new-access*", ACCESS),
    ("sched-new-gate-script", ACCESS),
    ("sched-run/*", ACCESS),
    ("sched-edit/*", ACCESS),
    ("sched-delete/*", ACCESS),
    ("sched-enabled/*", ACCESS),
    ("sched-webhook-*", TRUST),
    ("sched-deliveries*", TRUST),
    ("sched-delivery*", TRUST),
    ("sched-create-btn", ACCESS),
    ("pr-comment-*", ASKS),
    ("issue-comment-*", ASKS),
    ("issue-toggle-state", ASKS),
    ("pr-actions", MERGES),
    ("pr-page-actions", MERGES),
    ("pr-thread-send", ASKS),
    ("pr-page-approve", MERGES),
    ("pr-page-merge*", MERGES),
    ("pr-page/merge-method", MERGES),
    ("pr-page-cancel-auto-merge", MERGES),
    ("pr-page-disable-auto-merge", MERGES),
    ("pr-page-reopen", MERGES),
    ("pr-page-review", MERGES),
    ("pr-view-approve", MERGES),
    ("pr-view-merge*", MERGES),
    ("pr-view-cancel-auto-merge", MERGES),
    ("pr-view-reopen", MERGES),
];

const ASKS: &str = "it asks for a decision, and that has to look the same everywhere";
const ACCESS: &str = "it says what agents may do without asking";
const MERGES: &str = "it approves or merges a pull request";
const TRUST: &str = "it is where a server is trusted";
const SETTINGS: &str = "Settings stays as r3 made it, so there is always a way back";

/// Elements that hold the window together: they can be colored, but not hidden or moved.
const STRUCTURAL: &[&str] = &[
    "rail-shell",
    "rail-row",
    "rail-content",
    "split",
    "main-column",
    "main-row",
    "workspace-main",
    "chat-main-column",
    "timeline-content",
    "composer-shell",
    "composer-card",
    "composer-input",
    "composer-actions",
    "toolbar",
];

/// Exact legacy ↔ new key alias pairs (non-transitive, one hop).
const EXACT_ALIASES: &[(&str, &str)] = &[
    ("nav-rail", "nav-bar"),
    ("rail-master", "nav-hub"),
    ("rail-threads", "nav-threads"),
    ("rail-prs", "nav-prs"),
    ("rail-automations", "nav-automations"),
    ("rail-usage", "nav-server"),
    ("rail-usage", "nav-usage"),
    ("rail-settings", "nav-server"),
    ("rail-settings", "nav-settings"),
    ("master-home-env-pill", "hub-to"),
];

fn has_key_boundary(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(['-', '/', '*'])
}

fn may_alias(s: &str) -> bool {
    s.starts_with("nav-")
        || s.starts_with("rail-")
        || s.starts_with("master-")
        || s.starts_with("hub-")
}

/// Alternate legacy/new keys equivalent to `key` (one hop, non-transitive).
pub fn key_aliases(key: &str) -> Vec<String> {
    if !may_alias(key) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |alias: String| {
        if alias != key && !out.contains(&alias) {
            out.push(alias);
        }
    };

    for &(a, b) in EXACT_ALIASES {
        if key == a {
            push(b.to_owned());
        } else if key == b {
            push(a.to_owned());
        }
    }

    if let Some(rest) = key.strip_prefix("rail-page/") {
        push(format!("nav-page/{rest}"));
    } else if let Some(rest) = key.strip_prefix("nav-page/") {
        push(format!("rail-page/{rest}"));
    }

    if let Some(rest) = key.strip_prefix("master-needs-you")
        && has_key_boundary(rest)
    {
        push(format!("hub-needs{rest}"));
    }
    if let Some(rest) = key.strip_prefix("hub-needs-you")
        && has_key_boundary(rest)
    {
        push(format!("master-needs-you{rest}"));
        push(format!("hub-needs{rest}"));
    } else if let Some(rest) = key.strip_prefix("hub-needs")
        && has_key_boundary(rest)
    {
        push(format!("master-needs-you{rest}"));
    }

    if let Some(rest) = key.strip_prefix("master-home-")
        && !rest.starts_with("env-pill/")
    {
        push(format!("hub-{rest}"));
    } else if let Some(rest) = key.strip_prefix("master-") {
        push(format!("hub-{rest}"));
    } else if let Some(rest) = key.strip_prefix("hub-")
        && !rest.starts_with("env-pill")
    {
        push(format!("master-home-{rest}"));
        push(format!("master-{rest}"));
    }

    out
}

/// Whether `pattern` matches `key` directly or through any safe legacy/new key alias.
pub fn matches_with_aliases(pattern: &str, key: &str) -> bool {
    if matches(pattern, key) {
        return true;
    }
    if !may_alias(key) && !may_alias(pattern) {
        return false;
    }
    if key_aliases(key).iter().any(|alias| matches(pattern, alias)) {
        return true;
    }
    key_aliases(pattern).iter().any(|alias| matches(alias, key))
}

fn is_protected_direct(key: &str) -> bool {
    PROTECTED.iter().any(|(pattern, _)| matches(pattern, key))
}

pub fn is_protected(key: &str) -> bool {
    is_protected_direct(key) || key_aliases(key).iter().any(|alias| is_protected_direct(alias))
}

/// Whether `key` is a list whose rows can ask the user for something. They are built after what is
/// around them, so nobody can look whether one does.
pub fn may_hold_protected(key: &str) -> bool {
    key.starts_with("timeline-turns/")
        || key.starts_with("master-stream/")
        || key.starts_with("master-needs-you")
        || key.starts_with("master-sheet")
        || key.starts_with("hub-stream/")
        || key.starts_with("hub-needs")
        || key.starts_with("hub-sheet")
}

fn why_protected_direct(pattern: &str) -> Option<&'static str> {
    PROTECTED
        .iter()
        .find(|(protected, _)| {
            matches(protected, pattern)
                // `settings-n*` still means settings, though it isn't one key.
                || (pattern.contains('*')
                    && protected
                        .strip_suffix('*')
                        .is_some_and(|stem| pattern.starts_with(stem)))
        })
        .map(|(_, why)| *why)
}

/// Why `pattern` can't be customized, when it names a protected element. A wider pattern may still
/// cover some; those are left alone when the rules meet them, by [`is_protected`].
pub fn why_protected(pattern: &str) -> Option<&'static str> {
    why_protected_direct(pattern)
        .or_else(|| key_aliases(pattern).into_iter().find_map(|alias| why_protected_direct(&alias)))
}

/// The protected keys, together with why.
pub fn protected_list() -> impl Iterator<Item = (&'static str, Vec<&'static str>)> {
    let mut whys: Vec<&'static str> = Vec::new();
    for (_, why) in PROTECTED {
        if !whys.contains(why) {
            whys.push(why);
        }
    }
    whys.into_iter().map(|why| {
        (why, PROTECTED.iter().filter(|(_, w)| *w == why).map(|(key, _)| *key).collect())
    })
}

/// Whether `pattern` covers a part of the frame.
pub fn is_structural(pattern: &str) -> bool {
    STRUCTURAL.iter().any(|key| matches(pattern, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_and_the_way_back_are_protected() {
        for key in [
            "settings",
            "settings-nav-About",
            "confirm-delete-yes",
            "confirm-guest-share",
            "file-changed-on-disk",
            "terminal-link",
            "terminal-end-confirm",
            "worktree-setup-recovery",
            "terminal-end-cancel",
            "inspector-guest-url",
            "inspector-guest-share",
            "inspector-guest-revoke",
            "secret-input/r1",
            "qopt/1/2",
            "request/r1",
            "wf-choice/run/name/0",
            "wf-q-run-name",
            "approvals-inbox",
            "approvals-inbox-review/thr/req",
            "approvals-inbox-item/thr/req",
            "master-needs-you-rail",
            "master-ask-approval/env/thr/req",
            "master-ask-allow/env/thr/req",
            "master-ask/item",
            "master-home-env-pill",
            "nav-server-set-home/env-1",
            "master-reply-banner",
            "master-sheet-reply-input",
            "master-launch-perm",
            "master-launch-project",
            "master-launch-worktree",
            "master-launch-env",
            "master-working-stop/env/thr",
            "master-event-impl/ev1",
            "master-batch-settle/env/grp",
            "feedback-send/r1",
            "feedback-decline/r1",
            "draft-hero-runtime-toggle",
            "composer-runtime-mode",
            "sc-perm-full-access",
            "sched-new-workspace",
            "sched-new-access",
            "sched-new-access/bound-full-access",
            "sched-create-btn",
            "pr-page-approve",
            "pr-page-merge",
            "pr-page-merge-cancel",
            "pr-page-reopen",
            "pr-page-review",
            "pr-view-merge",
            "pr-view-reopen",
            "git-commit-btn",
            "git-push-btn",
            "git-pr-btn",
            "toolbar-run-script",
            "toolbar-scripts",
            "cb-run/0",
            "browser-setup-command",
            "browser-setup-copy",
            "browser-file-save",
            "browser-download-save",
            "hub-needs",
            "hub-needs-section",
            "hub-ask/1",
            "hub-ask-allow/e/t/r",
            "hub-to",
            "hub-env-pill",
            "hub-event-action/ev1",
            "hub-reply-banner",
            "hub-launch-perm",
            "ui-preview-bar",
            "ui-preview-before",
            "ui-preview-undo",
            "pr-actions",
            "pr-page-actions",
            "pr-thread-send",
            "github-setup-btn",
            "onboard-github-connect",
            "source-secret-token",
            "source-rule-edit",
            "notifications-bell",
            "notifications-bell-count",
            "notifications-tray",
            "notifications-tray-popover",
        ] {
            assert!(is_protected(key), "{key}");
            assert!(why_protected(key).is_some(), "{key}");
        }
        assert!(why_protected("settings-n*").is_some());
        assert!(why_protected("question/*").is_some());
        assert!(why_protected("hub-needs*").is_some());
        assert!(why_protected("hub-ask*").is_some());
        assert!(why_protected("hub-event-action/*").is_some());
        assert!(why_protected("ui-preview-*").is_some());
        assert!(why_protected("github-setup*").is_some());
        assert!(why_protected("onboard-github*").is_some());
        assert!(why_protected("source-secret*").is_some());
        assert!(why_protected("source-rule*").is_some());
        assert!(may_hold_protected("timeline-turns/t1"));
        assert!(may_hold_protected("master-stream/master-scroll"));
        assert!(may_hold_protected("master-needs-you-rail"));
        assert!(may_hold_protected("hub-stream/scroll"));
        assert!(may_hold_protected("hub-needs-section"));
        assert!(may_hold_protected("hub-sheet-0"));
        for key in [
            "nav-rail",
            "nav-bar",
            "nav-hub",
            "nav-threads",
            "nav-prs",
            "nav-automations",
            "nav-usage",
            "nav-usage-pill",
            "nav-server",
            "rail-settings",
            "hub-band",
            "hub-header",
            "hub-row/env/t1",
            "thread/abc",
            "composer-card",
            "toolbar-leading",
            "pr-page/1",
            "item/a",
        ] {
            assert!(!is_protected(key) && why_protected(key).is_none(), "{key}");
        }
    }

    #[test]
    fn key_aliases_match_bidirectionally_without_cross_talk() {
        for (pattern, key) in [
            ("nav-rail", "nav-bar"),
            ("nav-bar", "nav-rail"),
            ("rail-master", "nav-hub"),
            ("nav-hub", "rail-master"),
            ("rail-threads", "nav-threads"),
            ("nav-threads", "rail-threads"),
            ("rail-prs", "nav-prs"),
            ("nav-prs", "rail-prs"),
            ("rail-automations", "nav-automations"),
            ("nav-automations", "rail-automations"),
            ("rail-usage", "nav-server"),
            ("rail-settings", "nav-server"),
            ("nav-server", "rail-usage"),
            ("nav-server", "rail-settings"),
            ("rail-page/*", "nav-page/standup"),
            ("nav-page/*", "rail-page/standup"),
            ("master-home-*", "hub-header"),
            ("hub-*", "master-home-header"),
            ("master-stream/*", "hub-stream/main"),
            ("hub-stream/*", "master-stream/main"),
            ("master-row/*", "hub-row/env/t1"),
            ("hub-row/*", "master-row/env/t1"),
            ("master-needs-you*", "hub-needs-rail"),
            ("hub-needs*", "master-needs-you-rail"),
            ("master-home-env-pill", "hub-to"),
            ("hub-to", "master-home-env-pill"),
        ] {
            assert!(matches_with_aliases(pattern, key), "{pattern} should match {key}");
        }
        assert!(!matches_with_aliases("rail-usage", "rail-settings"));
        assert!(!matches_with_aliases("rail-settings", "rail-usage"));
        assert!(!matches_with_aliases("master-home-header", "master-header"));
    }

    #[test]
    fn a_pattern_that_covers_the_frame_is_structural() {
        assert!(is_structural("rail-shell") && is_structural("rail-*") && is_structural("composer-*"));
        assert!(!is_structural("rail-usage") && !is_structural("thread/*"));
    }
}
