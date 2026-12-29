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
    ("banner-*", "it reports a problem"),
    ("floating-toast-stack", "it reports problems"),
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
    ("sched-new-access", ACCESS),
    ("sched-new-gate-script", ACCESS),
    ("sched-webhook-*", TRUST),
    ("sched-deliveries*", TRUST),
    ("sched-delivery*", TRUST),
    ("sched-create-btn", ACCESS),
    ("pr-comment-*", ASKS),
    ("issue-comment-*", ASKS),
    ("issue-toggle-state", ASKS),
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

pub fn is_protected(key: &str) -> bool {
    PROTECTED.iter().any(|(pattern, _)| matches(pattern, key))
}

/// Whether `key` is a list whose rows can ask the user for something. They are built after what is
/// around them, so nobody can look whether one does.
pub fn may_hold_protected(key: &str) -> bool {
    key.starts_with("timeline-turns/")
        || key.starts_with("master-stream/")
        || key.starts_with("master-needs-you")
        || key.starts_with("master-sheet")
}

/// Why `pattern` can't be customized, when it names a protected element. A wider pattern may still
/// cover some; those are left alone when the rules meet them, by [`is_protected`].
pub fn why_protected(pattern: &str) -> Option<&'static str> {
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
        ] {
            assert!(is_protected(key), "{key}");
            assert!(why_protected(key).is_some(), "{key}");
        }
        assert!(why_protected("settings-n*").is_some());
        assert!(why_protected("question/*").is_some());
        assert!(may_hold_protected("timeline-turns/t1"));
        assert!(may_hold_protected("master-stream/master-scroll"));
        assert!(may_hold_protected("master-needs-you-rail"));
        for key in ["nav-rail", "rail-settings", "thread/abc", "composer-card", "toolbar-leading", "pr-page/1", "item/a"] {
            assert!(!is_protected(key) && why_protected(key).is_none(), "{key}");
        }
    }

    #[test]
    fn a_pattern_that_covers_the_frame_is_structural() {
        assert!(is_structural("rail-shell") && is_structural("rail-*") && is_structural("composer-*"));
        assert!(!is_structural("rail-usage") && !is_structural("thread/*"));
    }
}
