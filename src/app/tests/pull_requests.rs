#![forbid(unsafe_code)]

//! Navigation, explicit PR messages, merge confirmation, and narrow window layout.

use std::sync::mpsc::Receiver;

use rune::{Mods, PhysicalInput};
use serde_json::json;

use super::integrity::{
    OTHER_PR, PR, active, apply, click, commands, detail, drawer, issue, issues_page, live,
    may_all, reads, settle,
};
use super::*;
use crate::client::ClientCommand;

/// The page with `OTHER_PR`, which is the viewer's own, open and loaded with `settings` for the
/// ways its repository lets it be merged.
fn page(settings: serde_json::Value, w: f32) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.switch_tab(WorkspaceTab::PullRequests);
    let entry = state.pull_requests.iter().find(|p| p.number == 415).cloned().expect("listed");
    state.open_pull_request_entry(&entry);
    let mut rt = Runtime::new(state, view, (w, 860.0), Env::new(true, 1.0));
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    let mut loaded = detail(OTHER_PR, may_all());
    loaded.merge_capabilities = serde_json::from_value(settings).expect("settings");
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded { key: OTHER_PR.to_owned(), detail: loaded },
    );
    commands(&sent);
    (rt, sent)
}

fn every_method() -> serde_json::Value {
    json!({ "merge": true, "squash": true, "rebase": true })
}

fn press(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn type_in(rt: &mut Runtime<AppState>, words: &str) {
    for letter in words.chars() {
        rt.key(KeyEvent::from(Key::Text(letter.to_string())));
    }
}

fn command_click(rt: &mut Runtime<AppState>, key: &str) {
    rt.physical_input(PhysicalInput::Modifiers(Mods { cmd: true, ..Mods::default() }));
    click(rt, key);
    rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
}

fn launches(sent: &Receiver<ClientCommand>) -> Vec<crate::client::LaunchThreadRequest> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::LaunchThread(request) => Some(*request),
            _ => None,
        })
        .collect()
}

fn auto_merges(sent: &Receiver<ClientCommand>) -> usize {
    commands(sent)
        .iter()
        .filter(|c| {
            matches!(c, ClientCommand::RunPullRequestAction { action, .. } if action == "enable-auto-merge")
        })
        .count()
}

/// Whether assistive technology is told that the box or item with `key` is checked.
fn checked(rt: &Runtime<AppState>, key: &str) -> Option<bool> {
    fn find<'a>(value: &'a serde_json::Value, end: &str) -> Option<&'a serde_json::Value> {
        if value.get("p").and_then(|p| p.as_str()).is_some_and(|p| p.ends_with(end)) {
            return Some(value);
        }
        match value {
            serde_json::Value::Array(all) => all.iter().find_map(|v| find(v, end)),
            serde_json::Value::Object(all) => all.values().find_map(|v| find(v, end)),
            _ => None,
        }
    }
    let json: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("valid JSON");
    let node = find(&json, &key.replace('/', "%2F")).unwrap_or_else(|| panic!("{key} is told"));
    node.get("c").and_then(|c| c.as_str()).map(|c| c == "true")
}

fn tip(rt: &mut Runtime<AppState>, key: &str) -> String {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
    rt.pointer_move(x, y);
    settle(rt);
    let tip = rt.state.active_tooltip.clone().unwrap_or_else(|| panic!("{key} explains itself"));
    rt.pointer_move(1.0, 1.0);
    settle(rt);
    assert_eq!(tip.anchor_key, key);
    tip.action
}

fn disabled(rt: &Runtime<AppState>, key: &str) -> bool {
    let element = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    element.unwrap_or_else(|| panic!("{key} is on screen")).disabled
}

#[test]
fn status_groups_combine_ready_and_blocked_rows_and_keep_drafts_with_waiting() {
    let mut state = AppState::new_with_fixtures();
    let pr = |n| test_pr("proj-t3code", "acme/shop", n, &format!("Change {n}"));
    let mut blocked = pr(1);
    blocked.mergeability = "conflicting".to_owned();
    let mut review = pr(2);
    review.viewer_review_requested = true;
    let mut waiting = pr(3);
    waiting.checks_state = Some("pending".to_owned());
    let mut draft = pr(4);
    draft.is_draft = true;
    let mut approved = pr(5);
    approved.review_decision = Some("approved".to_owned());
    let mut done = pr(7);
    done.state = "merged".to_owned();
    state.pull_requests = vec![blocked, review, waiting, draft, approved, pr(6), done].into();
    state.switch_tab(WorkspaceTab::PullRequests);
    let rt = mount_sized(state, 1360.0, 900.0);
    let groups: Vec<_> = crate::ui::prs_issues_view::open_pr_sections(&rt.state)
        .into_iter()
        .map(|(_, prs)| prs.iter().map(|p| p.number).collect::<Vec<_>>())
        .collect();
    assert_eq!(groups, [vec![1, 5, 6], vec![2], vec![3, 4]]);
    for label in [
        "Your move",
        "To review",
        "Waiting",
        "Conflicts",
        "Approved",
        "Can merge",
        "Draft",
        "Done",
    ] {
        assert!(reads(&rt, label), "{label}");
    }
    assert!(rt.find("pr-row/acme/shop-7").is_none());
}

#[test]
fn quoting_blockers_appends_editable_text_and_only_send_starts_a_thread_at_the_pr_head() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    let mut loaded = detail(OTHER_PR, may_all());
    loaded.mergeability = "conflicting".to_owned();
    loaded.review_decision = Some("changes-requested".to_owned());
    loaded.checks =
        serde_json::from_value(json!([{ "name": "lint", "status": "failure" }])).unwrap();
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: OTHER_PR.to_owned(),
            detail: loaded,
        },
    );
    assert!(reads(
        &rt,
        "No thread yet. Your message starts one on change."
    ));
    assert!(disabled(&rt, "pr-thread-send"));
    assert!(disabled(&rt, "pr-page-merge"));
    assert!(reads(&rt, "Merge opens when conflicts are resolved"));
    click(&mut rt, "pr-thread-input");
    type_in(&mut rt, "Look here first.");
    settle(&mut rt);
    command_click(&mut rt, "pr-blocker-add/conflicts");
    click(&mut rt, "pr-blocker-add/checks");
    click(&mut rt, "pr-blocker-add/changes-requested");
    let input = &active(&rt).message_input;
    assert!(input.focused);
    assert!(
        input
            .text
            .starts_with("Look here first.\nResolve the merge conflicts with main")
    );
    assert!(input.text.contains("lint") && input.text.contains("changes requested"));
    assert_eq!(input.text.lines().count(), 4);
    assert!(!disabled(&rt, "pr-thread-send"));
    assert!(launches(&sent).is_empty());
    press(
        &mut rt,
        Key::Enter,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert!(launches(&sent).is_empty());

    // Replace all the suggestions. Preserve whitespace and Markdown exactly as edited.
    let message = "  Check **only** this.\nNo push.  ";
    rt.update(|s, _| {
        s.active_pr_view.as_mut().unwrap().message_input = crate::composer_md::new_edit(message);
    });
    settle(&mut rt);
    click(&mut rt, "pr-thread-send");
    let requests = launches(&sent);
    let [request] = requests.as_slice() else {
        panic!("one new thread")
    };
    assert_eq!(request.initial_prompt.as_deref(), Some(message));
    assert_eq!(request.project_id, "proj-t3code");
    assert!(request.use_worktree);
    assert_eq!(request.worktree_base_ref.as_deref(), Some("change"));
    assert_eq!(request.link_pr.as_ref().unwrap().key(), OTHER_PR);
    assert!(request.context_threads.is_empty());
    assert!(active(&rt).message_input.text.is_empty());
    assert!(rt.find("pr-page-open-agent").is_some());
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    command_click(&mut rt, "pr-thread-open");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        request.thread_id.as_deref()
    );
    assert!(rt.state.composer.text.is_empty());
    assert!(commands(&sent).iter().all(|cmd| !matches!(
        cmd,
        ClientCommand::SendMessage { .. } | ClientCommand::LaunchThread(_)
    )));
}

#[test]
fn drawer_sends_verbatim_to_the_named_thread_and_keeps_the_chat_draft() {
    let (mut rt, sent) = drawer(may_all());
    rt.on_key = Some(handle_key);
    let mut loaded = detail(PR, may_all());
    loaded.checks =
        serde_json::from_value(json!([{ "name": "unit", "status": "failure" }])).unwrap();
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: PR.to_owned(),
            detail: loaded,
        },
    );
    assert!(rt.find("pr-thread-bar").is_some());
    assert!(reads(&rt, "Merge opens when checks pass"));
    assert!(disabled(&rt, "pr-page-merge"));
    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("Keep this draft");
        let thread = s.thread_by_id_mut("thr-rune-port").unwrap();
        thread.status = "running".to_owned();
    });
    settle(&mut rt);
    click(&mut rt, "pr-blocker-add/checks");
    assert!(active(&rt).message_input.focused);
    type_in(&mut rt, " just look");
    settle(&mut rt);
    let edited = active(&rt).message_input.text.clone();
    assert!(edited.ends_with(" just look"));
    assert!(commands(&sent).iter().all(|cmd| !matches!(
        cmd,
        ClientCommand::SendMessage { .. } | ClientCommand::LaunchThread(_)
    )));
    click(&mut rt, "pr-thread-send");
    let sent = commands(&sent);
    assert_eq!(
        sent.iter()
            .filter(|c| matches!(c, ClientCommand::SendMessage { .. }))
            .count(),
        1
    );
    assert!(sent.iter().any(|c| matches!(c,
        ClientCommand::SendMessage { thread_id, draft, .. } if thread_id == "thr-rune-port" && draft.text == edited)));
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::LaunchThread(_)))
    );
    assert_eq!(rt.state.composer.text, "Keep this draft");
    assert!(active(&rt).message_input.text.is_empty());
}

#[test]
fn pr_send_requires_text_and_permission_and_typing_does_not_navigate() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    click(&mut rt, "pr-thread-input");
    type_in(&mut rt, "  ");
    settle(&mut rt);
    assert!(disabled(&rt, "pr-thread-send"));
    type_in(&mut rt, "jko");
    press(
        &mut rt,
        Key::Enter,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    type_in(&mut rt, "more");
    settle(&mut rt);
    assert_eq!(active(&rt).key, OTHER_PR);
    assert_eq!(active(&rt).message_input.text, "  jko\nmore");
    rt.update(|s, _| {
        s.auth_session.authenticated = true;
        s.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
        s.auth_session.permissions = None;
    });
    settle(&mut rt);
    assert!(disabled(&rt, "pr-thread-send"));
    press(&mut rt, Key::Enter, Mods::default());
    rt.click("pr-thread-send");
    settle(&mut rt);
    assert!(launches(&sent).is_empty());
    assert_eq!(active(&rt).message_input.text, "  jko\nmore");
}

#[test]
fn required_reviews_and_drafts_explain_the_next_native_action() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    let mut loaded = detail(OTHER_PR, may_all());
    loaded.review_decision = Some("review-required".to_owned());
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: OTHER_PR.to_owned(),
            detail: loaded,
        },
    );
    assert!(disabled(&rt, "pr-page-merge"));
    assert!(reads(&rt, "Merge opens once approved"));
    click(&mut rt, "pr-page-merge");
    assert!(rt.state.pr_confirm_merge.is_none());
    assert!(super::integrity::merges(&sent).is_empty());
    let mut loaded = detail(OTHER_PR, may_all());
    loaded.is_draft = true;
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: OTHER_PR.to_owned(),
            detail: loaded,
        },
    );
    assert!(rt.find("pr-page-ready").is_some());
    assert!(reads(&rt, "Mark ready"));
    assert!(rt.find("pr-page-merge").is_none());
}

// Opening threads

#[test]
fn return_opens_a_linked_thread_without_writing_a_message() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    let entry = rt.state.pull_requests.iter().find(|p| p.number == 415).cloned().expect("listed");
    rt.update(move |s, _| {
        let thread = s.threads.iter_mut().find(|t| t.id == "thr-rune-port").expect("a thread");
        thread.branch = Some(Box::<str>::from(entry.head_branch.as_str()));
        thread.project_id = entry.project_id.clone();
        let listed = s.pull_requests.iter_mut().find(|p| p.number == 415).expect("listed");
        listed.review_decision = Some("approved".to_owned());
        listed.checks_state = Some("passing".to_owned());
        listed.mergeability = "mergeable".to_owned();
        s.composer = crate::composer_md::new_edit("");
    });
    settle(&mut rt);
    assert!(rt.find("pr-page-merge").is_some());
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));
    assert!(rt.state.composer.text.is_empty(), "nothing is written for it");
    assert!(launches(&sent).is_empty());
}

#[test]
fn an_issue_writes_its_prompt_in_a_new_thread_and_runs_nothing() {
    let (mut rt, sent) = issues_page(vec![issue("proj-t3code", "7", "open")]);
    let threads = rt.state.threads.len();
    assert!(rt.find("issue-start/acme/shop/7").is_none());
    click(&mut rt, "issue-row/acme/shop-7");
    click(&mut rt, "issue-start-thread");

    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    let draft = rt.state.selected_thread.clone().expect("a new thread");
    let thread = rt.state.thread_by_id(&draft).expect("it is listed");
    assert_eq!(thread.title, "#7 Issue 7");
    assert_eq!(thread.project_id, "proj-t3code");
    assert_eq!(rt.state.threads.len(), threads + 1);
    assert!(rt.state.draft_threads.contains(&draft), "the server hasn't heard of it");
    assert!(rt.state.composer.text.contains("Issue 7"), "{}", rt.state.composer.text);
    assert!(rt.state.composer.focused);
    assert!(launches(&sent).is_empty(), "the user looks at it first");
}

#[test]
fn an_issue_runs_in_the_background_with_command_as_new_threads_are_set_to() {
    let (mut rt, sent) = issues_page(vec![issue("proj-t3code", "7", "open")]);
    let selected = rt.state.selected_thread.clone();
    rt.update(|s, _| {
        s.set_new_thread_supervised(true);
        s.set_new_thread_worktree(false);
        // The open thread may do anything, which is no reason for this one to.
        for thread in &mut s.threads {
            thread.runtime_mode = "full-access".to_owned();
        }
    });
    settle(&mut rt);
    click(&mut rt, "issue-row/acme/shop-7");
    command_click(&mut rt, "issue-start-thread");

    let started = launches(&sent);
    let [request] = started.as_slice() else { panic!("one agent starts, not {}", started.len()) };
    assert_eq!(request.project_id, "proj-t3code");
    assert_eq!(request.runtime_mode, "approval-required");
    assert!(!request.use_worktree);
    assert!(request.initial_prompt.as_deref().is_some_and(|p| p.contains("Issue 7")));
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests, "the list stays");
    assert_eq!(rt.state.selected_thread, selected);
}

// The page

#[test]
fn merge_methods_are_listed_rather_than_stepped_through() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    assert_eq!(active(&rt).merge_method, "squash");
    click(&mut rt, "pr-page/merge-method");
    assert_eq!(active(&rt).merge_method, "squash", "opening the list picks nothing");
    for method in ["merge", "squash", "rebase"] {
        assert!(rt.find(&format!("pr-page-merge-method/{method}")).is_some(), "{method}");
    }
    assert_eq!(checked(&rt, "pr-page-merge-method/squash"), Some(true), "the one in use");
    assert_eq!(checked(&rt, "pr-page-merge-method/rebase"), Some(false));

    click(&mut rt, "pr-page-merge-method/rebase");
    assert_eq!(active(&rt).merge_method, "rebase");
    assert!(rt.find("pr-page-merge-method/rebase").is_none(), "picking one closes the list");

    // Escape and a click elsewhere close it and change nothing.
    click(&mut rt, "pr-page/merge-method");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.is_pr_merge_menu_open());
    click(&mut rt, "pr-page/merge-method");
    assert!(rt.state.is_pr_merge_menu_open());
    rt.pointer_down(700.0, 700.0);
    rt.pointer_up(700.0, 700.0);
    settle(&mut rt);
    assert!(!rt.state.is_pr_merge_menu_open());
    assert_eq!(active(&rt).merge_method, "rebase");
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);

    // What is being confirmed can't be changed underneath.
    click(&mut rt, "pr-page-merge");
    assert!(rt.find("pr-page/merge-method").is_none());
    click(&mut rt, "pr-page-merge");
    assert_eq!(super::integrity::merges(&sent), [Some("rebase".to_owned())]);
}

#[test]
fn return_does_nothing_behind_the_list_of_merge_methods() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    click(&mut rt, "pr-page/merge-method");
    let threads = rt.state.threads.len();
    press(&mut rt, Key::Enter, Mods::default());
    press(&mut rt, Key::Enter, Mods { cmd: true, ..Mods::default() });
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert_eq!(rt.state.threads.len(), threads);
    assert!(launches(&sent).is_empty());
}

#[test]
fn the_buttons_go_under_the_title_when_there_is_no_room_beside_it() {
    let at = |w: f32| {
        let (rt, _sent) = page(every_method(), w);
        let title = rect_of(&rt, "pr-page-title").expect("a title");
        let buttons = rect_of(&rt, "pr-page-actions").expect("buttons");
        (title, buttons)
    };
    let (title, buttons) = at(1360.0);
    assert!(buttons.0 >= title.0 + title.2, "beside it: {title:?} {buttons:?}");
    let (title, buttons) = at(980.0);
    assert!(buttons.1 >= title.1 + title.3, "under it: {title:?} {buttons:?}");
    assert!((buttons.0 - title.0).abs() < 1.0, "and lined up with it");
}

#[test]
fn a_narrow_page_shows_the_list_or_a_pull_request() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = Runtime::new(state, view, (700.0, 800.0), Env::new(true, 1.0));
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    let entry = rt.state.pull_requests.iter().find(|p| p.number == 415).expect("listed");
    let row = &crate::ui::prs_issues_view::pr_row_key(entry);
    assert!(rt.find(row).is_some(), "the list comes first");
    assert!(rt.find("pr-page-detail").is_none() && rt.find("pr-page-back").is_none());
    let (_, _, wide, _) = rect_of(&rt, row).expect("a row");
    assert!(wide > 500.0, "with the whole width: {wide}");

    click(&mut rt, row);
    assert!(rt.find("pr-page-detail").is_some() && rt.find(row).is_none());
    assert!(reads(&rt, "← Back to PRs"));
    click(&mut rt, "pr-page-back");
    assert!(rt.find(row).is_some() && rt.find("pr-page-detail").is_none());

    // From the list, Return opens the one that's picked. It writes no prompt for what isn't shown.
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert!(rt.find("pr-page-detail").is_some());

    let (rt, _sent) = page(every_method(), 1360.0);
    assert!(rt.find(row).is_some() && rt.find("pr-page-detail").is_some(), "both fit");
    assert!(rt.find("pr-page-back").is_none());
}

#[test]
fn tabs_and_viewed_boxes_say_what_they_are_and_can_be_reached_with_the_keyboard() {
    let focusable = |rt: &Runtime<AppState>, key: &str| {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && e.focusable)
    };
    let (mut rt, _sent) = page(every_method(), 1360.0);
    load_diff(&mut rt, OTHER_PR, 3);
    for tab in ["conversation", "files", "checks", "commits"] {
        assert!(focusable(&rt, &format!("pr-page-tab/{tab}")), "{tab}");
    }
    click(&mut rt, "pr-page-tab/files");
    assert!(focusable(&rt, "pr-file-viewed/0"));
    assert_eq!(checked(&rt, "pr-file-viewed/0"), Some(false));
    click(&mut rt, "pr-file-viewed/0");
    assert_eq!(checked(&rt, "pr-file-viewed/0"), Some(true));

    let (mut rt, _sent) = drawer(may_all());
    load_diff(&mut rt, PR, 3);
    for tab in ["conversation", "files", "checks", "commits"] {
        assert!(focusable(&rt, &format!("pr-page-tab/{tab}")), "{tab}");
    }
    click(&mut rt, "pr-page-tab/files");
    assert!(focusable(&rt, "pr-file-viewed/0"));
    click(&mut rt, "pr-file-viewed/0");
    assert_eq!(checked(&rt, "pr-file-viewed/0"), Some(true));
}

// The drawer

/// A pull request that is waiting for its checks, on a host other than GitHub.
fn waiting(rt: &mut Runtime<AppState>) {
    let mut loaded = detail(PR, may_all());
    let viewer = json!({
        "actions": ["merge", "ready", "enable-auto-merge"],
        "verdicts": ["comment", "approve"],
        "comment": true,
        "resolve": true,
    });
    loaded.viewer_permissions = serde_json::from_value(viewer).expect("permissions");
    if let Some(capabilities) = loaded.capabilities.as_mut() {
        capabilities.actions.push("enable-auto-merge".to_owned());
    }
    loaded.provider = "gitlab".to_owned();
    loaded.merge_capabilities = serde_json::from_value(every_method()).expect("settings");
    loaded.auto_merge_enabled = Some(false);
    loaded.checks =
        serde_json::from_value(json!([{ "name": "test", "status": "pending" }])).expect("checks");
    apply(rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: loaded });
}

#[test]
fn the_drawer_asks_before_it_turns_auto_merge_on() {
    let (mut rt, sent) = drawer(may_all());
    waiting(&mut rt);
    assert!(reads(&rt, "Auto-merge"));
    assert!(rt.find("pr-page/merge-method").is_some());

    click(&mut rt, "pr-page-merge");
    assert_eq!(auto_merges(&sent), 0, "the first press only asks");
    assert!(reads(&rt, "Confirm auto-merge"));
    assert!(rt.find("pr-page/merge-method").is_none(), "what is confirmed stays as it was read");
    click(&mut rt, "pr-page-merge-cancel");
    assert!(!reads(&rt, "Confirm auto-merge"));
    click(&mut rt, "pr-page-merge");
    assert_eq!(auto_merges(&sent), 0, "cancelling starts over");
    click(&mut rt, "pr-page-merge");
    assert_eq!(auto_merges(&sent), 1);
}

#[test]
fn the_drawer_names_the_host_and_offers_one_approval() {
    let (mut rt, sent) = drawer(may_all());
    waiting(&mut rt);
    assert_eq!(tip(&mut rt, "pr-page-approve"), "Approve this pull request on GitLab");
    assert!(tip(&mut rt, "pr-page-merge").contains("GitLab"));
    assert!(!disabled(&rt, "pr-page-approve"));

    let mut loaded = detail(PR, may_all());
    loaded.provider = "gitlab".to_owned();
    loaded.review_decision = Some("approved".to_owned());
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: loaded });
    rt.update(|s, _| {
        let listed = s.pull_requests.iter_mut().find(|p| p.number == 3795).expect("listed");
        listed.review_decision = Some("approved".to_owned());
        listed.checks_state = Some("passing".to_owned());
        listed.mergeability = "mergeable".to_owned();
    });
    settle(&mut rt);
    assert!(disabled(&rt, "pr-page-approve"));
    commands(&sent);
    rt.click("pr-page-approve");
    settle(&mut rt);
    assert!(commands(&sent).is_empty(), "it is approved already");
    assert_eq!(tip(&mut rt, "pr-page-merge"), "Rebase and merge on GitLab");
}

fn load_diff(rt: &mut Runtime<AppState>, key: &str, lines: usize) {
    let file = |name: &str| {
        format!(
            "diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -0,0 +1,{lines} @@\n{}",
            "+let x = 1;\n".repeat(lines)
        )
    };
    let patch = format!("{}{}", file("src/a.rs"), file("src/b.rs"));
    let diff = PullRequestDiffResult { patch, ..PullRequestDiffResult::default() };
    apply(rt, ClientEvent::PullRequestDiffLoaded { key: key.to_owned(), diff });
}

#[test]
fn unified_pr_diff_and_merge_menu_work_in_right_panel_and_hub_sheet() {
    let reviewable_detail = || {
        let mut loaded = detail(PR, may_all());
        loaded.merge_capabilities = serde_json::from_value(every_method()).expect("settings");
        if let Some(caps) = loaded.capabilities.as_mut() {
            caps.review = Some(crate::protocol::PullRequestReviewCapabilities {
                verdicts: vec![
                    "comment".to_owned(),
                    "approve".to_owned(),
                    "request-changes".to_owned(),
                ],
                inline_comment: true,
                range_comment: Some(true),
                reply: true,
                resolve: true,
            });
        }
        loaded
    };

    // 1. Thread right panel renders the full virtualized DiffView with no 80-line truncation
    //    or "Open full diff in PRs" detour, and opens the shared merge-method popover in place.
    let (mut rt, sent) = drawer(may_all());
    rt.on_key = Some(handle_key);
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: reviewable_detail() });
    load_diff(&mut rt, PR, 200);

    click(&mut rt, "pr-page/merge-method");
    assert!(rt.find("pr-page-merge-method/rebase").is_some());
    click(&mut rt, "pr-page-merge-method/rebase");
    assert_eq!(active(&rt).merge_method, "rebase");

    click(&mut rt, "pr-page-tab/files");
    assert_eq!(active(&rt).tab, PrViewTab::Files);
    assert!(rt.find(&format!("pr-diff/{PR}")).is_some(), "right panel mounts DiffView");
    assert!(rt.find("pr-files-open-page").is_none(), "no Open full diff in PRs workaround");
    click(&mut rt, "pr-file-toggle/1");
    assert!(!active(&rt).diff_state.collapsed(1));
    assert!(rt.find("pr-file-open-page/1").is_none(), "200-line file is not truncated at 80 lines");

    // Inline review commenting + "Show" from the review dialog stay in the right panel.
    let line = rune_kit::diff::LineRef::new(rune_kit::diff::Side::New, 2);
    rt.update(|s, tx| {
        s.start_line_comment(rune_kit::diff::LineRange { file: 1, start: line, end: line });
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert!(rt.state.pr_reviews.is_writing());
    type_in(&mut rt, "Check this line");
    click(&mut rt, "pr-line-comment-add");
    click(&mut rt, "pr-page-tab/conversation");
    assert_eq!(active(&rt).tab, PrViewTab::Conversation);
    click(&mut rt, "pr-page-review");
    let cid = rt.state.pr_reviews.comments(PR)[0].id.clone();
    commands(&sent);
    click(&mut rt, &format!("confirm-pr-review-show/{cid}"));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat, "stays in thread right panel");
    assert_eq!(active(&rt).tab, PrViewTab::Files);
    assert!(commands(&sent).is_empty(), "showing a line comment in place sends no reload RPC");

    // 2. Hub PR sheet renders the exact same unified pr-detail view, DiffView, and merge popover.
    let (mut state, _sent) = live();
    let entry = state.pull_requests.iter().find(|p| p.number == 3795).cloned().expect("listed");
    let resolved = crate::ui::prs_issues_view::make_resolved_pr_link(&entry);
    state.switch_tab(WorkspaceTab::Master);
    let env_id = crate::app::master_feed::norm_env_id(&state.environment.environment_id);
    state.push_master_sheet_pr(env_id, None, resolved);
    let mut rt = super::harness::runtime(state);
    rt.on_key = Some(handle_key);
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: reviewable_detail() });
    load_diff(&mut rt, PR, 200);

    assert!(rt.find("pr-detail").is_some(), "Hub sheet mounts unified pr-detail");
    click(&mut rt, "pr-page/merge-method");
    assert!(rt.find("pr-page-merge-method/merge").is_some(), "merge popover works in Hub sheet");
    click(&mut rt, "pr-page-merge-method/merge");
    assert_eq!(active(&rt).merge_method, "merge");

    click(&mut rt, "pr-page-tab/files");
    assert!(rt.find(&format!("pr-diff/{PR}")).is_some(), "Hub sheet mounts DiffView");
    assert!(rt.find("pr-files-open-page").is_none());
    click(&mut rt, "pr-file-toggle/0");
    assert!(!active(&rt).diff_state.collapsed(0));

    // Inline comment + Show from review dialog stay inside the Hub PR sheet.
    rt.update(|s, tx| {
        s.start_line_comment(rune_kit::diff::LineRange { file: 0, start: line, end: line });
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    type_in(&mut rt, "Looks good in Hub");
    click(&mut rt, "pr-line-comment-add");
    click(&mut rt, "pr-page-tab/conversation");
    click(&mut rt, "pr-page-review");
    let cid = rt.state.pr_reviews.comments(PR)[0].id.clone();
    click(&mut rt, &format!("confirm-pr-review-show/{cid}"));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master, "stays in Hub PR sheet");
    assert_eq!(active(&rt).tab, PrViewTab::Files);
}

#[test]
fn the_drawer_counts_the_linked_threads_it_leaves_out() {
    let (mut rt, _sent) = drawer(may_all());
    assert!(rt.find("pr-view-more-threads").is_none());
    rt.update(|s, _| {
        let entry = s.pull_requests.iter().find(|p| p.number == 3795).cloned().expect("listed");
        for n in 0..5 {
            let mut side = ThreadShell {
                id: format!("thr-extra-{n}"),
                project_id: entry.project_id.clone(),
                title: format!("PR #3795 extra {n}"),
                branch: Some(Box::<str>::from(entry.head_branch.as_str())),
                ..ThreadShell::default()
            };
            s.threads.push(side.clone());
            side.id = format!("thr-side-{n}");
            side.lineage = Some(Box::new(crate::protocol::ThreadLineage {
                parent_thread_id: Some("thr-rune-port".to_owned()),
                side_chat: Some(true),
                ..Default::default()
            }));
            s.threads.push(side);
        }
    });
    settle(&mut rt);
    let entry = rt.state.pull_requests.iter().find(|p| p.number == 3795).cloned().expect("listed");
    let threads = rt.state.threads_linked_to_pr_in_env(None, &entry);
    let sides = rt.state.side_chats_linked_to_pr(&entry, &threads);
    assert!(threads.len() >= 5 && sides.len() >= 5);
    assert!(rt.find("pr-view-more-threads").is_some());
    assert!(rt.find("pr-view-more-side-chats").is_some());
    let (threads, sides) = (threads.len() - 3, sides.len() - 3);
    assert!(reads(&rt, &format!("+{threads} more")), "{threads} threads are left out");
    assert!(reads(&rt, &format!("+{sides} more")), "{sides} side chats are left out");
}

#[test]
fn a_reply_on_its_way_cannot_be_changed_or_lost() {
    let (mut rt, sent) = drawer(may_all());
    let activity = json!({ "reviewThreads": [{
        "id": "T1",
        "path": "src/a.rs",
        "line": 1,
        "side": "right",
        "comments": [{ "id": "c1", "body": "Why?", "createdAt": "2026-12-18T00:00:00Z" }],
    }] });
    apply(
        &mut rt,
        ClientEvent::PullRequestActivityLoaded {
            key: PR.to_owned(),
            activity: serde_json::from_value(activity).expect("an activity"),
        },
    );
    click(&mut rt, "pr-thread-reply/T1");
    assert!(reads(&rt, "⌘↩ to reply"));
    rt.click("pr-reply-input");
    type_in(&mut rt, "Because");
    settle(&mut rt);
    press(&mut rt, Key::Enter, Mods::default());
    assert!(active(&rt).action_busy.is_none(), "↩ starts a new line");
    type_in(&mut rt, "it is");
    press(&mut rt, Key::Enter, Mods { cmd: true, ..Mods::default() });
    assert_eq!(rt.state.pr_reply.text, "Because\nit is");
    let replies = |sent: &Receiver<ClientCommand>| {
        commands(sent)
            .into_iter()
            .filter_map(|c| match c {
                ClientCommand::ReplyToPullRequestThread { body, .. } => Some(body),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(replies(&sent), ["Because\nit is"]);

    // Nothing typed now would be part of what was sent, so nothing can be.
    type_in(&mut rt, " lost");
    settle(&mut rt);
    assert_eq!(rt.state.pr_reply.text, "Because\nit is");
    assert!(disabled(&rt, "pr-reply-cancel") && disabled(&rt, "pr-reply-send"));

    let error = "The host said no".to_owned();
    apply(&mut rt, ClientEvent::PullRequestActionFailed { key: PR.to_owned(), error });
    assert_eq!(rt.state.pr_reply.text, "Because\nit is", "it is there to send again");
    type_in(&mut rt, ".");
    settle(&mut rt);
    assert_eq!(rt.state.pr_reply.text, "Because\nit is.");
    click(&mut rt, "pr-reply-send");
    assert_eq!(replies(&sent), ["Because\nit is."]);
    apply(
        &mut rt,
        ClientEvent::PullRequestActionDone {
            key: PR.to_owned(),
            message: "Replied".to_owned(),
            summary: None,
            merge: None,
        },
    );
    assert!(rt.find("pr-reply-input").is_none());
    assert!(!rt.state.has_pr_reply_draft(PR, "T1"));
}

#[test]
fn pr_switcher_scrolls_horizontally_with_mouse_wheel_and_reveals_active_pill() {
    let mut state = super::harness::connected();
    let tid = state.selected_thread.clone().expect("active thread");
    let prs: Vec<crate::protocol::ResolvedThreadPr> = (451u64..=463)
        .map(|num| crate::protocol::ResolvedThreadPr {
            project_id: "proj-1".to_owned(),
            host: Some("github.com".to_owned()),
            repository: "acme/web-app".to_owned(),
            number: num,
            url: format!("https://github.com/acme/web-app/pull/{num}"),
            state: Some(if num >= 460 { "open" } else { "merged" }.to_owned()),
            title: Some(format!("PR #{num}")),
            head_branch: Some(format!("branch-{num}")),
            base_branch: Some("main".to_owned()),
            ..Default::default()
        })
        .collect();
    for p in &prs {
        state.apply_pr_link_local_only(&tid, p.clone());
    }
    let first = prs.last().unwrap().clone(); // #463 (open, first pill)
    let last = prs.first().unwrap().clone(); // #451 (merged, off-screen right pill)
    state.open_thread_pr(Some(tid.clone()), first);

    let mut rt = super::harness::runtime(state);
    settle(&mut rt);

    let (sx, sy, sw, sh) =
        super::harness::rect_of(&rt, "pr-view-switcher").expect("pr-view-switcher mounted");
    let (x0_before, _, _, _) = super::harness::rect_of(&rt, "pr-switch/acme/web-app#463")
        .expect("first pill mounted");
    // Plain vertical mouse wheel (non-precise, no Shift) scrolls horizontal strip right.
    let cx = sx + sw * 0.5;
    let cy = sy + sh * 0.5;
    rt.wheel_event(rune::WheelEvent::new(0.0, -120.0).at(cx, cy).precise(false));
    for _ in 0..24 {
        rt.frame(1.0 / 60.0);
    }
    let (x0_after, _, _, _) = super::harness::rect_of(&rt, "pr-switch/acme/web-app#463")
        .expect("first pill after wheel");
    assert!(
        x0_after < x0_before - 10.0,
        "mouse wheel should scroll pr-view-switcher horizontally (before={x0_before}, after={x0_after})"
    );

    // Opening a PR whose pill sits past the right edge auto-scrolls that pill into view.
    rt.update(|s, tx| {
        s.open_thread_pr(Some(tid.clone()), last.clone());
        s.apply_pending_layout_effects(tx);
    });
    for _ in 0..24 {
        rt.frame(1.0 / 60.0);
    }
    let strip = super::harness::rect_of(&rt, "pr-view-switcher").unwrap();
    let active_pill = super::harness::rect_of(&rt, "pr-switch/acme/web-app#451")
        .expect("target pill mounted");
    assert!(
        active_pill.0 >= strip.0 && active_pill.0 + active_pill.2 <= strip.0 + strip.2 + 1.0,
        "active PR pill must be scrolled inside pr-view-switcher viewport (pill={active_pill:?}, strip={strip:?})"
    );
}

#[test]
fn wide_markdown_table_scrolls_horizontally_with_bottom_scrollbar() {
    let mut state = super::harness::connected();
    let tid = state.selected_thread.clone().expect("active thread");
    let wide_md = concat!(
        "Cross-region comparison:\n\n",
        "| Region | `fetchBatchRecords` p50 / p99 | `write_batch_index` req/s/node | Est. serial RPC duty (rate × p50) | Cache Storage p50 / hit ratio % | `cold_snapshot_load` p50 / p90 | 24h timeouts (% of cold) | Cold share of /search |\n",
        "|---|---:|---:|---:|---:|---:|---:|---:|\n",
        "| region-a | 10.0 / 25.0 ms | 12.0 | 5.0% | 20.0 ms / 90.0% | 15.0 / 30.0 ms | 100 (0.01%) | 2.50% |\n",
        "| region-b | 50.0 / 100.0 ms | 8.00 (+ 1.00 warm sync) | ~40–50% | 120.0 ms / 60.0% | 250.0 / 500.0 ms | 12,000 (10.0%) | 1.50% |\n\n",
        "| Key | Value |\n",
        "|---|---|\n",
        "| ok | yes |\n",
    );
    state.timelines.insert(
        tid.clone(),
        vec![
            crate::protocol::TimelineItem::UserMessage {
                id: "u-tbl".to_owned(),
                message_id: "u-tbl".to_owned(),
                text: "Compare regions".to_owned(),
                attachments: Vec::new(),
                timestamp: String::new(),
                automation: None,
            },
            crate::protocol::TimelineItem::AssistantMessage {
                id: "a-tbl".to_owned(),
                message_id: "a-tbl".to_owned(),
                text: wide_md.to_owned(),
                streaming: false,
                timestamp: String::new(),
                meta: None,
            },
        ],
    );

    let mut rt = super::harness::runtime(state);
    settle(&mut rt);

    // Find both tables and their horizontal scroll bars inside the rendered assistant message.
    let elems = rt.elements();
    let table_bars: Vec<_> = elems
        .iter()
        .filter(|e| {
            e.key.as_deref() == Some("scroll-bar")
                && e.path.contains("md%2Fa-tbl/")
                && e.path.contains("/scroll-scroll-area/")
        })
        .collect();
    assert_eq!(table_bars.len(), 2, "expected scroll-bar wrappers on both tables");
    assert!(
        table_bars[0].opacity > 0.9 && table_bars[0].rect[2] > 200.0,
        "wide overflowing Markdown table must show its bottom horizontal scrollbar at rest (op={}, rect={:?})",
        table_bars[0].opacity,
        table_bars[0].rect
    );
    assert_eq!(
        table_bars[1].rect[2], 0.0,
        "narrow fitting Markdown table must collapse its horizontal scrollbar to zero width (rect={:?})",
        table_bars[1].rect
    );

    let wide_th_before = elems
        .iter()
        .find(|e| e.key.as_deref() == Some("th") && e.path.contains("md%2Fa-tbl/"))
        .expect("wide table header")
        .rect;
    let wide_bar_rect = table_bars[0].rect;
    let wide_viewport_rect = elems
        .iter()
        .find(|e| {
            e.key.as_deref() == Some("scroll")
                && e.path.contains("md%2Fa-tbl/")
                && e.rect[2] > 200.0
        })
        .expect("wide table scroll viewport")
        .rect;
    assert!(
        wide_bar_rect[1] >= wide_viewport_rect[1] + wide_viewport_rect[3] - 12.0,
        "horizontal scrollbar must sit along the bottom edge of the wide table (bar={wide_bar_rect:?}, vp={wide_viewport_rect:?})"
    );

    // Horizontal swipe/wheel scrolls the wide table sideways.
    let cx = wide_viewport_rect[0] + wide_viewport_rect[2] * 0.5;
    let cy = wide_viewport_rect[1] + wide_viewport_rect[3] * 0.5;
    rt.wheel_xy(cx, cy, -180.0, 0.0);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let wide_th_after = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("th") && e.path.contains("md%2Fa-tbl/"))
        .expect("wide table header after horizontal wheel")
        .rect;
    assert!(
        wide_th_after[0] < wide_th_before[0] - 40.0,
        "horizontal wheel must scroll the wide table left (before={wide_th_before:?}, after={wide_th_after:?})"
    );
}

#[test]
fn pr_project_filter_and_refresh_fetch_open_prs_separately_and_follow_cursors() {
    let (mut state, sent) = live();
    state.projects = vec![
        crate::protocol::ProjectShell {
            id: "proj-core".to_owned(),
            title: "core-engine".to_owned(),
            workspace_root: "/workspace/dev/core-engine".to_owned(),
            ..Default::default()
        },
        crate::protocol::ProjectShell {
            id: "proj-web".to_owned(),
            title: "web-app".to_owned(),
            workspace_root: "/workspace/dev/web-app".to_owned(),
            ..Default::default()
        },
        crate::protocol::ProjectShell {
            id: "proj-umbrella".to_owned(),
            title: "dev".to_owned(),
            workspace_root: "/workspace/dev".to_owned(),
            ..Default::default()
        },
        crate::protocol::ProjectShell {
            id: "proj-archived".to_owned(),
            title: "old-repo".to_owned(),
            workspace_root: "/workspace/old-repo".to_owned(),
            archived_at: Some("2026-01-01T00:00:00Z".to_owned()),
            ..Default::default()
        },
    ]
    .into();
    state.pull_requests.clear();
    commands(&sent);

    // 1. Selecting a project fetches `state: "open"` separately (never `state: "all"`), so
    // merged/closed PRs cannot starve open PRs.
    state.toggle_pr_filter_project("proj-core".to_owned());
    let cmds = commands(&sent);
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { state, project_id, .. }
                if state == "open" && project_id.as_deref() == Some("proj-core")
        )),
        "selecting a project must request state=\"open\" for that project"
    );
    assert!(
        !cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { state, .. } if state == "all"
        )),
        "selecting a project must never mix merged/closed PRs via state=\"all\""
    );

    // 2. Refresh scopes global batches strictly to tracked projects (excluding umbrella + archived)
    // and requests dedicated state=\"open\" for the selected project.
    state.refresh_prs_and_issues();
    let refresh_cmds = commands(&sent);
    let epoch = state.pr_refresh_epoch;
    let open_global = refresh_cmds.iter().find_map(|c| match c {
        ClientCommand::LoadPullRequests { state, project_id: None, project_ids, refresh_epoch, .. }
            if state == "open" && *refresh_epoch == epoch =>
        {
            Some(project_ids.clone())
        }
        _ => None,
    });
    assert_eq!(
        open_global,
        Some(vec!["proj-core".to_owned(), "proj-web".to_owned()]),
        "global open PR fetch must scope strictly to active tracked projects"
    );
    assert!(
        refresh_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { state, project_id, refresh_epoch, .. }
                if state == "open"
                    && project_id.as_deref() == Some("proj-core")
                    && *refresh_epoch == epoch
        )),
        "refresh with selected project must request dedicated open PRs for that project"
    );

    // 3. Truncated open PR page with `next_page` increments expected batches, dispatches page 2
    // with continuation cursors, and retains open PRs from both pages after settling.
    let expected_before = state.pr_refresh_expected_batches;
    let make_open = |num: u64| crate::protocol::PullRequestEntry {
        provider: "github".to_owned(),
        host: "github.com".to_owned(),
        project_id: "proj-core".to_owned(),
        project_title: "core-engine".to_owned(),
        repository: "acme/core-engine".to_owned(),
        number: num,
        title: format!("Open PR #{num}"),
        state: "open".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "teammate".to_owned(),
            name: None,
        })),
        ..Default::default()
    };
    let next_cmd = ClientCommand::LoadPullRequests {
        state: "open".to_owned(),
        project_id: Some("proj-core".to_owned()),
        project_ids: Vec::new(),
        limit: 99,
        cursors: HashMap::from([("github.com:acme/core-engine".to_owned(), "c2".to_owned())]),
        page: 1,
        merge: true,
        refresh_epoch: epoch,
    };
    state.apply_event(ClientEvent::PullRequestsLoaded {
        result: crate::protocol::PullRequestListResult {
            entries: vec![make_open(3900)],
            truncated: true,
            next_cursors: HashMap::from([(
                "github.com:acme/core-engine".to_owned(),
                "c2".to_owned(),
            )]),
            ..Default::default()
        },
        merge: true,
        refresh_epoch: epoch,
        next_page: Some(Box::new(next_cmd)),
    });
    assert_eq!(state.pr_refresh_expected_batches, expected_before + 1);
    let follow = commands(&sent);
    assert!(
        follow.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { state, project_id, page: 1, cursors, refresh_epoch, .. }
                if state == "open"
                    && project_id.as_deref() == Some("proj-core")
                    && cursors.get("github.com:acme/core-engine").map(String::as_str) == Some("c2")
                    && *refresh_epoch == epoch
        )),
        "truncated open PR list must automatically request continuation page"
    );

    // Finish remaining batches including page 2 (#3750).
    state.apply_event(ClientEvent::PullRequestsLoaded {
        result: crate::protocol::PullRequestListResult {
            entries: vec![make_open(3750)],
            ..Default::default()
        },
        merge: true,
        refresh_epoch: epoch,
        next_page: None,
    });
    while state.pull_requests_loading() {
        state.apply_event(ClientEvent::PullRequestsLoaded {
            result: Default::default(),
            merge: true,
            refresh_epoch: epoch,
            next_page: None,
        });
    }
    let nums: Vec<u64> = state.pull_requests.iter().map(|p| p.number).collect();
    assert!(nums.contains(&3900) && nums.contains(&3750), "both open PR pages must survive settle: {nums:?}");
}

#[test]
fn unresolved_threads_block_merge_disables_immediate_merge_but_allows_auto_merge() {
    let (mut rt, sent) = drawer(may_all());
    let mut loaded = detail(PR, may_all());
    loaded.unresolved_threads_block_merge = Some(true);
    loaded.mergeability = "mergeable".to_owned();
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: loaded });
    rt.update(|s, _| {
        if let Some(listed) = s.pull_requests.iter_mut().find(|p| p.number == 3795) {
            listed.checks_state = Some("passing".to_owned());
            listed.mergeability = "mergeable".to_owned();
            listed.review_decision = Some("approved".to_owned());
        }
    });
    settle(&mut rt);

    let gate = rt.state.pr_gate(PR).expect("pr gate");
    assert!(gate.unresolved_threads_block_merge);
    assert!(!gate.merge_ready(), "unresolved threads block immediate merge");
    assert!(disabled(&rt, "pr-page-merge"));
    assert_eq!(tip(&mut rt, "pr-page-merge"), "Resolve all threads before merging");

    // Clicking merge does not send a merge command while blocked.
    commands(&sent);
    rt.update(|s, _| s.confirm_or_merge_active_pr());
    assert!(commands(&sent).is_empty());

    // Once the host stops blocking on unresolved threads, immediate merge is re-enabled.
    let mut cleared = detail(PR, may_all());
    cleared.unresolved_threads_block_merge = Some(false);
    cleared.mergeability = "mergeable".to_owned();
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: cleared });
    let gate = rt.state.pr_gate(PR).expect("pr gate");
    assert!(gate.merge_ready());
    assert!(!disabled(&rt, "pr-page-merge"));
}

#[test]
fn drawer_new_thread_toggle_launches_fresh_worktree_thread_while_keeping_open_thread() {
    let (mut rt, sent) = drawer(may_all());
    rt.on_key = Some(handle_key);
    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("Keep this draft");
    });
    settle(&mut rt);

    assert!(rt.find("pr-thread-new").is_some());
    assert!(rt.find("pr-thread-open").is_some());
    assert!(rt.find("pr-thread-existing").is_none());

    // Typing then switching destination preserves the draft text and focuses the PR input.
    click(&mut rt, "pr-thread-input");
    type_in(&mut rt, "Audit the slippage math.");
    settle(&mut rt);

    click(&mut rt, "pr-thread-new");
    assert!(active(&rt).message_new_thread);
    assert!(active(&rt).message_input.focused);
    assert_eq!(active(&rt).message_input.text, "Audit the slippage math.");
    assert!(reads(&rt, "New thread"));
    assert!(reads(&rt, "on change"));
    assert!(rt.find("pr-thread-new").is_none());
    assert!(rt.find("pr-thread-existing").is_some());
    assert!(rt.find("pr-thread-open").is_some());

    // Switching back to the existing thread also preserves the draft text.
    click(&mut rt, "pr-thread-existing");
    assert!(!active(&rt).message_new_thread);
    assert!(active(&rt).message_input.focused);
    assert_eq!(active(&rt).message_input.text, "Audit the slippage math.");
    assert!(rt.find("pr-thread-new").is_some());
    assert!(rt.find("pr-thread-existing").is_none());

    // Toggling back to New thread and clicking Send launches a fresh worktree thread on the PR head
    // without messaging the existing linked thread or touching the chat composer draft.
    click(&mut rt, "pr-thread-new");
    click(&mut rt, "pr-thread-send");
    let dispatched = commands(&sent);
    assert!(
        !dispatched
            .iter()
            .any(|c| matches!(c, ClientCommand::SendMessage { .. })),
        "sending in New thread mode must not message the existing thread"
    );
    let launched: Vec<_> = dispatched
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::LaunchThread(req) => Some(*req),
            _ => None,
        })
        .collect();
    let [request] = launched.as_slice() else {
        panic!("expected exactly one LaunchThread, got {}", launched.len());
    };
    assert!(!request.reuse_existing_thread);
    assert!(request.use_worktree);
    assert_eq!(request.worktree_base_ref.as_deref(), Some("change"));
    assert_eq!(request.initial_prompt.as_deref(), Some("Audit the slippage math."));
    assert_eq!(request.link_pr.as_ref().unwrap().key(), PR);
    assert_ne!(request.thread_id.as_deref(), Some("thr-rune-port"));
    assert_eq!(rt.state.composer.text, "Keep this draft");
    assert!(active(&rt).message_input.text.is_empty());
    assert!(!active(&rt).message_new_thread);
    assert!(rt.find("pr-thread-new").is_some());
    assert!(rt.find("pr-thread-existing").is_none());

    // Open thread now jumps to the newly started thread.
    click(&mut rt, "pr-thread-open");
    assert_eq!(rt.state.selected_thread.as_deref(), request.thread_id.as_deref());
}

#[test]
fn pr_page_new_thread_toggle_keeps_open_thread_and_guards_missing_head_branch_and_read_only() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    let entry = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 415)
        .cloned()
        .expect("listed");
    rt.update(move |s, _| {
        s.apply_pr_link_local_only(
            "thr-rune-port",
            crate::ui::prs_issues_view::make_resolved_pr_link(&entry),
        );
    });
    settle(&mut rt);

    // Clear head_branch on both the listed PR and loaded detail to test the missing-branch guard.
    rt.update(|s, _| {
        if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 415) {
            p.head_branch.clear();
        }
        if let Some(d) = s.active_pr_view.as_mut().and_then(|v| v.detail.as_mut()) {
            d.head_branch.clear();
        }
        s.active_pr_view.as_mut().unwrap().message_input =
            crate::composer_md::new_edit("Check this");
    });
    settle(&mut rt);
    assert!(!disabled(&rt, "pr-thread-send"));

    click(&mut rt, "pr-thread-new");
    assert!(reads(&rt, "Waiting for the head branch."));
    assert!(disabled(&rt, "pr-thread-send"));
    assert!(rt.find("pr-thread-open").is_some());

    // Open thread still jumps to the existing linked thread even while toggled to New thread.
    click(&mut rt, "pr-thread-open");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));
    assert!(launches(&sent).is_empty());

    // Switching back to PullRequests and returning to existing mode re-enables Send.
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    click(&mut rt, "pr-thread-existing");
    assert!(!disabled(&rt, "pr-thread-send"));

    // Read-only sessions disable the New thread toggle as well as Send.
    rt.update(|s, _| {
        s.auth_session.authenticated = true;
        s.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
        s.auth_session.permissions = None;
    });
    settle(&mut rt);
    assert!(disabled(&rt, "pr-thread-new"));
    assert!(disabled(&rt, "pr-thread-send"));
}

#[test]
fn cached_pr_view_resets_empty_new_thread_toggle_but_preserves_unsent_draft_target() {
    let (mut rt, _) = page(every_method(), 1360.0);
    let pr_a = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 415)
        .cloned()
        .expect("PR 415");
    let pr_b = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 3795)
        .cloned()
        .expect("PR 3795");
    let link_a = crate::ui::prs_issues_view::make_resolved_pr_link(&pr_a);
    rt.update(move |s, _| {
        s.apply_pr_link_local_only("thr-rune-port", link_a);
    });
    settle(&mut rt);

    // Toggle New thread with empty input -> switch away and back -> resets to existing thread.
    click(&mut rt, "pr-thread-new");
    assert!(active(&rt).message_new_thread);
    rt.update({
        let pr_b = pr_b.clone();
        move |s, _| s.open_pull_request_entry(&pr_b)
    });
    settle(&mut rt);
    rt.update({
        let pr_a = pr_a.clone();
        move |s, _| s.open_pull_request_entry(&pr_a)
    });
    settle(&mut rt);
    assert!(!active(&rt).message_new_thread);

    // Toggle New thread and type a draft -> switch away and back -> preserves both draft and target.
    click(&mut rt, "pr-thread-new");
    type_in(&mut rt, "Draft for fresh thread");
    settle(&mut rt);
    rt.update(move |s, _| s.open_pull_request_entry(&pr_b));
    settle(&mut rt);
    rt.update(move |s, _| s.open_pull_request_entry(&pr_a));
    settle(&mut rt);
    assert!(active(&rt).message_new_thread);
    assert_eq!(active(&rt).message_input.text, "Draft for fresh thread");
}

#[test]
fn single_linked_thread_row_renders_in_status_card_across_pr_page_and_hub_sheet() {
    // 1. PR page shows the linked thread row in the status card even when there is only one thread.
    let (mut rt, _) = page(every_method(), 1360.0);
    let pr = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 415)
        .cloned()
        .expect("PR 415");
    let link = crate::ui::prs_issues_view::make_resolved_pr_link(&pr);
    rt.update(move |s, _| {
        s.apply_pr_link_local_only("thr-rune-port", link);
    });
    settle(&mut rt);
    assert_eq!(rt.state.threads_linked_to_pr_in_env(None, &pr).len(), 1);
    assert!(
        rt.find("pr-page-thread/thr-rune-port").is_some(),
        "single linked thread must render a status-card row on the PR page"
    );
    assert!(rt.find("pr-page-open-thread/thr-rune-port").is_some());
    click(&mut rt, "pr-page-thread/thr-rune-port");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));

    // 2. Hub PR slide-over sheet renders the same linked thread row and pushes the thread sheet.
    let (mut state, _sent) = live();
    let entry = state.pull_requests.iter().find(|p| p.number == 3795).cloned().expect("listed");
    assert_eq!(state.threads_linked_to_pr_in_env(None, &entry).len(), 1);
    let resolved = crate::ui::prs_issues_view::make_resolved_pr_link(&entry);
    state.switch_tab(WorkspaceTab::Master);
    let env_id = crate::app::master_feed::norm_env_id(&state.environment.environment_id);
    state.push_master_sheet_pr(env_id, None, resolved);
    let mut rt = super::harness::runtime(state);
    rt.on_key = Some(handle_key);
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: PR.to_owned(),
            detail: detail(PR, may_all()),
        },
    );
    assert!(
        rt.find("pr-page-thread/thr-rune-port").is_some(),
        "single linked thread must render a status-card row in the Hub PR sheet"
    );
    click(&mut rt, "pr-page-thread/thr-rune-port");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(matches!(
        rt.state.master_feed.sheet_stack.last().map(|l| &l.kind),
        Some(crate::app::master_feed::MasterSheetKind::Thread { thread_id, .. })
            if thread_id == "thr-rune-port"
    ));
}

#[test]
fn single_archived_linked_thread_still_shows_in_status_card_and_opens() {
    let (mut rt, _) = page(every_method(), 1360.0);
    let pr = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 415)
        .cloned()
        .expect("PR 415");
    let project_id = pr.project_id.clone();
    let link = test_pr_link(&pr.repository, pr.number);
    rt.update(move |s, _| {
        let mut archived = test_thread("thr-archived-pr", &project_id, "Archived PR thread");
        archived.archived_at = Some("2026-12-22T00:00:00Z".into());
        archived.pull_requests = vec![link];
        s.archived_threads.push(archived);
    });
    settle(&mut rt);

    assert_eq!(rt.state.threads_linked_to_pr_in_env(None, &pr).len(), 1);
    assert!(
        rt.find("pr-page-thread/thr-archived-pr").is_some(),
        "single archived linked thread must still appear in the status card"
    );
    assert!(reads(&rt, "Archived"));
    click(&mut rt, "pr-page-thread/thr-archived-pr");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-archived-pr"));
}

#[test]
fn pr_standard_composer_submits_on_enter_and_cmd_enter_and_supports_plan_and_model_picker() {
    let (mut rt, sent) = page(every_method(), 1360.0);
    assert!(rt.find("pr-thread-card").is_some());
    assert!(rt.find("pr-thread-tools").is_some());
    assert!(rt.find("pr-thread-actions").is_some());
    assert!(rt.find("pr-thread-attach").is_some());
    assert!(rt.find(&format!("side-chat-plan/{PR_COMPOSER_MODEL_TARGET}")).is_some());
    assert!(
        rt.find(&format!("side-chat-model-trigger/{PR_COMPOSER_MODEL_TARGET}"))
            .is_some()
    );

    // Toggle Plan mode and open the standard 3-pane model picker anchored to the PR card.
    click(&mut rt, &format!("side-chat-plan/{PR_COMPOSER_MODEL_TARGET}"));
    assert_eq!(rt.state.pr_composer_interaction_mode(), "plan");
    click(&mut rt, &format!("side-chat-model-trigger/{PR_COMPOSER_MODEL_TARGET}"));
    assert!(rt.state.is_pr_composer_model_picker_open());
    assert!(rt.find("pr-thread-model-popover").is_some());

    // Pick a specific model and close the picker with Escape.
    let picked = crate::protocol::ModelSelection::new("codex", "gpt-5.4");
    rt.update({
        let picked = picked.clone();
        move |s, _| s.set_thread_model(PR_COMPOSER_MODEL_TARGET, picked)
    });
    settle(&mut rt);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.is_pr_composer_model_picker_open());
    assert!(active(&rt).message_input.focused);

    // Return submits the new PR thread carrying the chosen model and Plan mode.
    type_in(&mut rt, "Plan the rebase");
    settle(&mut rt);
    press(&mut rt, Key::Enter, Mods::default());
    let requests = launches(&sent);
    let [request] = requests.as_slice() else {
        panic!("expected one LaunchThread, got {}", requests.len());
    };
    assert_eq!(request.initial_prompt.as_deref(), Some("Plan the rebase"));
    assert_eq!(request.interaction_mode, "plan");
    assert_eq!(request.model_selection.model, "gpt-5.4");
    assert_eq!(request.model_selection.provider_label(), "codex");
    assert!(active(&rt).message_input.text.is_empty());

    // Now the PR targets that linked thread: toggling Plan and submitting with Cmd+Enter
    // updates the linked thread and sends a follow-up message.
    let linked_tid = request.thread_id.clone().expect("launched thread id");
    commands(&sent);
    click(&mut rt, &format!("side-chat-plan/{PR_COMPOSER_MODEL_TARGET}"));
    let cmds = commands(&sent);
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::SetThreadInteractionMode { thread_id, interaction_mode }
            if thread_id == &linked_tid && interaction_mode == "default"
    )));
    // Wait until the thread is no longer in-flight launching before sending follow-up.
    rt.update({
        let linked_tid = linked_tid.clone();
        move |s, _| {
            s.in_flight_launches.remove(&linked_tid);
        }
    });
    settle(&mut rt);
    click(&mut rt, "pr-thread-input");
    type_in(&mut rt, "Follow up via cmd+enter");
    settle(&mut rt);
    press(
        &mut rt,
        Key::Enter,
        Mods {
            cmd: true,
            ..Mods::default()
        },
    );
    let follow_cmds = commands(&sent);
    assert!(follow_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::SendMessage { thread_id, draft, .. }
            if thread_id == &linked_tid && draft.text == "Follow up via cmd+enter"
    )));
}

#[test]
fn pr_standard_composer_supports_attachments_and_busy_stop_controls() {
    let (mut rt, sent) = drawer(may_all());
    rt.on_key = Some(handle_key);

    // Busy linked thread: empty input turns pr-thread-send into an enabled Stop button.
    rt.update(|s, _| {
        let thread = s.thread_by_id_mut("thr-rune-port").unwrap();
        thread.status = "running".to_owned();
    });
    settle(&mut rt);
    assert!(!disabled(&rt, "pr-thread-send"));
    assert!(rt.find("pr-thread-stop").is_none());
    click(&mut rt, "pr-thread-send");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::StopThread(id) if id == "thr-rune-port")),
        "clicking pr-thread-send while busy & empty must stop the linked thread"
    );

    // With draft text while busy, a separate Stop button appears beside Send.
    rt.update(|s, _| {
        let thread = s.thread_by_id_mut("thr-rune-port").unwrap();
        thread.status = "running".to_owned();
        s.active_pr_view.as_mut().unwrap().message_input =
            crate::composer_md::new_edit("Steer this run");
    });
    settle(&mut rt);
    assert!(rt.find("pr-thread-stop").is_some());
    assert!(!disabled(&rt, "pr-thread-send"));

    // Clear draft, mark thread idle, and test attachment upload + send-with-attachment-only.
    rt.update(|s, _| {
        let thread = s.thread_by_id_mut("thr-rune-port").unwrap();
        thread.status = "idle".to_owned();
        s.active_pr_view.as_mut().unwrap().message_input = crate::composer_md::new_edit("");
        s.attach_pasted_png_to_pr(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4]);
    });
    settle(&mut rt);
    assert!(rt.find("pr-thread-attachments").is_some());
    assert!(disabled(&rt, "pr-thread-send"), "cannot send while attachment is uploading");
    let local_id = active(&rt).message_attachments[0].local_id.clone();
    apply(
        &mut rt,
        ClientEvent::AttachmentUploadReady {
            local_id,
            attachment_id: "srv-att-pr-1".to_owned(),
        },
    );
    assert!(!disabled(&rt, "pr-thread-send"), "ready attachment alone enables Send");
    commands(&sent);
    click(&mut rt, "pr-thread-send");
    let dispatched = commands(&sent);
    assert!(dispatched.iter().any(|c| matches!(
        c,
        ClientCommand::SendMessage { thread_id, draft, .. }
            if thread_id == "thr-rune-port"
                && draft.attachments.len() == 1
                && draft.attachments[0].id == "srv-att-pr-1"
    )));
    assert!(active(&rt).message_attachments.is_empty());
}

#[test]
fn pr_open_thread_prefers_actual_thread_over_scheduled_automations_and_excludes_hub_feeders() {
    use crate::protocol::{ScheduledTaskListResult, ScheduledTaskSummary};

    let (mut rt, _) = page(every_method(), 1360.0);
    let pr = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 415)
        .cloned()
        .expect("PR 415");
    let project_id = pr.project_id.clone();
    let link_hub = test_pr_link(&pr.repository, pr.number);
    let link_ci = test_pr_link(&pr.repository, pr.number);
    let link_actual = crate::ui::prs_issues_view::make_resolved_pr_link(&pr);

    rt.update(move |s, _| {
        s.apply_pr_link_local_only("thr-rune-port", link_actual);
        if let Some(t) = s.thread_by_id_mut("thr-rune-port") {
            t.status = "idle".to_owned();
            t.updated_at = "2027-01-02T09:00:00Z".to_owned();
        }

        // Hub-feeder automation linking PR #415 (newer & busy) must be excluded entirely.
        let mut hub_auto = test_thread(
            "t-hub-feeder",
            &project_id,
            "GitHub Hub: CI Checks & Thread Wake",
        );
        hub_auto.status = "running".to_owned();
        hub_auto.updated_at = "2027-01-02T10:05:00Z".to_owned();
        hub_auto.pull_requests = vec![link_hub];
        s.threads.push(hub_auto);

        // Non-Hub-feeder scheduled automation linking PR #415 (newer & busy) must rank below the
        // actual thread `thr-rune-port`.
        let mut ci_auto = test_thread("t-ci-watcher", &project_id, "CI Watcher");
        ci_auto.status = "running".to_owned();
        ci_auto.updated_at = "2027-01-02T10:04:00Z".to_owned();
        ci_auto.pull_requests = vec![link_ci];
        s.threads.push(ci_auto);

        s.apply_event(ClientEvent::ScheduledTasksLoaded(ScheduledTaskListResult {
            tasks: vec![
                ScheduledTaskSummary {
                    id: "sched-hub".to_owned(),
                    title: "GitHub Hub: CI Checks & Thread Wake".to_owned(),
                    prompt: "Emit ```r3-hub with \"keep_thread_row\":false.".to_owned(),
                    enabled: true,
                    project_id: project_id.clone(),
                    thread_id: Some("t-hub-feeder".to_owned()),
                    thread_mode: Some("fresh_session".to_owned()),
                    ..ScheduledTaskSummary::default()
                },
                ScheduledTaskSummary {
                    id: "sched-ci".to_owned(),
                    title: "CI Watcher".to_owned(),
                    prompt: "Check CI status and summarize failures.".to_owned(),
                    enabled: true,
                    project_id: project_id.clone(),
                    thread_id: Some("t-ci-watcher".to_owned()),
                    thread_mode: Some("fresh_session".to_owned()),
                    ..ScheduledTaskSummary::default()
                },
            ],
            time_zone: None,
        }));
    });
    settle(&mut rt);

    let linked_ids: Vec<String> = rt
        .state
        .threads_linked_to_pr_in_env(None, &pr)
        .into_iter()
        .map(|t| t.id.clone())
        .collect();
    assert_eq!(
        linked_ids,
        vec!["thr-rune-port".to_owned(), "t-ci-watcher".to_owned()],
        "Hub-feeder automation must be excluded and actual thread must precede scheduled automation"
    );
    assert!(rt.find("pr-page-thread/t-hub-feeder").is_none());
    assert!(rt.find("pr-page-thread/thr-rune-port").is_some());

    // Header Open thread jumps to `thr-rune-port`, not `t-ci-watcher` or `t-hub-feeder`.
    click(&mut rt, "pr-page-open-agent");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));

    // Return on the PR page also opens `thr-rune-port`.
    rt.update(|s, tx| {
        s.selected_thread = Some("t-ci-watcher".to_owned());
        s.composer.focused = false;
        s.switch_tab(WorkspaceTab::PullRequests);
        tx.blur();
    });
    settle(&mut rt);
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));

    // When a PR has ONLY a non-Hub-feeder coding automation (no human thread), Open thread still
    // falls back to that automation.
    rt.update(|s, _| {
        if let Some(t) = s.thread_by_id_mut("thr-rune-port") {
            t.pull_requests.clear();
            t.linked_pull_request = None;
            t.branch_pull_request = None;
            t.branch = None;
        }
        s.switch_tab(WorkspaceTab::PullRequests);
    });
    settle(&mut rt);
    click(&mut rt, "pr-page-open-agent");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("t-ci-watcher"));
}
