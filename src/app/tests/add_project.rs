#![forbid(unsafe_code)]

use std::sync::mpsc::Receiver;

use super::harness::{
    click, commands, forget, live, pick_popup, press, runtime, settle, shows, write,
};
use super::*;
use crate::client::{ClientCommand, ClientEvent};
use crate::protocol::{
    FilesystemBrowseEntry, FilesystemBrowseResult, ProjectCloneStartResult,
    ProjectCreateNewResult, ServerConfigSnapshot, SourceControlDiscoveryResult,
    SourceControlProviderAuth, SourceControlProviderDiscoveryItem, SourceControlRepositoryInfo,
};

fn live_configured() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.apply_event(ClientEvent::ServerConfigLoaded(Box::new(
        ServerConfigSnapshot {
            new_projects_root: Some("~/Projects".to_owned()),
            settings: serde_json::json!({
                "addProjectBaseDirectory": "~/src",
                "ghqCloneLayout": false,
                "offeredSourceControlProviders": { "github": true }
            }),
            ..ServerConfigSnapshot::default()
        },
    )));
    let rt = runtime(state);
    forget(&sent);
    (rt, sent)
}

fn open_add_project(rt: &mut Runtime<AppState>) {
    rt.update(|s, _| s.open_modal(ActiveModal::AddProject));
    settle(rt);
}

fn apply(rt: &mut Runtime<AppState>, event: ClientEvent) {
    rt.update(|s, _| s.apply_event(event));
    settle(rt);
}

fn type_text(rt: &mut Runtime<AppState>, s: &str) {
    for ch in s.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(rt);
}

fn in_lab_sidebar(rt: &Runtime<AppState>, thread_id: &str) -> bool {
    rt.state
        .partition_lab_threads()
        .active
        .iter()
        .any(|t| t.id == thread_id)
}

fn source_row_key(rt: &Runtime<AppState>, id: &str) -> String {
    let idx = rt
        .state
        .add_project_source_rows()
        .iter()
        .position(|r| r.id == id)
        .unwrap_or_else(|| panic!("{id} source row"));
    format!("add-proj-src/{idx}")
}

fn github_discovery(authenticated: bool) -> SourceControlDiscoveryResult {
    let auth = if authenticated {
        SourceControlProviderAuth {
            status: "authenticated".to_owned(),
            account: Some("demo".to_owned()),
            host: Some("github.com".to_owned()),
            detail: None,
        }
    } else {
        SourceControlProviderAuth {
            status: "unauthenticated".to_owned(),
            account: None,
            host: None,
            detail: Some("Run `gh auth login` on the server.".to_owned()),
        }
    };
    SourceControlDiscoveryResult {
        source_control_providers: vec![SourceControlProviderDiscoveryItem {
            kind: "github".to_owned(),
            label: "GitHub".to_owned(),
            status: "available".to_owned(),
            install_hint: String::new(),
            auth,
        }],
    }
}

#[test]
fn new_project_flow_creates_project_publishes_and_hides_empty_draft_from_sidebar() {
    let (mut rt, sent) = live_configured();

    open_add_project(&mut rt);
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    assert_eq!(rt.state.add_project.step, AddProjectStep::Sources);
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::DiscoverSourceControl)),
        "opening Add Project queries source control discovery"
    );

    apply(
        &mut rt,
        ClientEvent::SourceControlDiscovered(Ok(github_discovery(true))),
    );

    // Select "New project" (first row).
    click(&mut rt, "add-proj-src/0");
    assert_eq!(rt.state.add_project.step, AddProjectStep::NewProject);
    assert!(shows(&rt, "add-proj-new-summary"));

    // Enter name and toggle private GitHub publish.
    type_text(&mut rt, "My Cool App");
    click(&mut rt, "add-proj-new-opt/0");
    assert!(rt.state.add_project.new_project_publishes);

    // Submit -> sends CreateNewProject with publish target.
    press(&mut rt, Key::Enter);
    let request_id = commands(&sent)
        .iter()
        .find_map(|c| match c {
            ClientCommand::CreateNewProject {
                request_id,
                name,
                publish_provider,
                publish_owner,
            } => {
                assert_eq!(name, "My Cool App");
                assert_eq!(publish_provider.as_deref(), Some("github"));
                assert_eq!(publish_owner.as_deref(), Some("demo"));
                Some(*request_id)
            }
            _ => None,
        })
        .expect("CreateNewProject sent");

    // Server confirms creation -> publishes private repo, closes modal, opens draft hero.
    apply(
        &mut rt,
        ClientEvent::NewProjectCreated {
            request_id,
            name: "My Cool App".to_owned(),
            publish_provider: Some("github".to_owned()),
            publish_owner: Some("demo".to_owned()),
            result: Ok(Box::new(ProjectCreateNewResult {
                project_id: "proj-my-cool-app".to_owned(),
                workspace_root: "/Users/demo/Projects/my-cool-app".to_owned(),
                commit_error: None,
            })),
        },
    );

    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(
        commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::PublishSourceControlRepository {
                cwd,
                provider,
                repository,
                visibility,
            } if cwd == "/Users/demo/Projects/my-cool-app"
                && provider == "github"
                && repository == "demo/my-cool-app"
                && visibility == "private"
        )),
        "expected PublishSourceControlRepository after CreateNewProject"
    );

    let draft_id = rt.state.selected_thread.clone().expect("draft opened");
    assert!(rt.state.draft_threads.contains(&draft_id));
    assert_eq!(
        rt.state.active_thread().unwrap().project_id,
        "proj-my-cool-app"
    );
    assert!(shows(&rt, "new-thread-hero"));

    // Prompt-less draft MUST NOT appear in Lab sidebar, Boring sidebar, or palette.
    assert!(
        !in_lab_sidebar(&rt, &draft_id),
        "empty draft must not appear in Lab sidebar"
    );
    assert!(
        !rt.state
            .sidebar_folders()
            .folders
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .any(|t| t.id == draft_id),
        "empty draft must not appear in Boring sidebar"
    );
    assert!(
        !shows(&rt, &format!("thread/{draft_id}")),
        "empty draft must not render a sidebar row"
    );

    // Switching away without writing a prompt prunes the empty draft completely.
    rt.update(|s, _| s.select_thread("thr-rune-port".to_owned()));
    settle(&mut rt);
    assert!(rt.state.thread_by_id(&draft_id).is_none());
    assert!(!rt.state.draft_threads.contains(&draft_id));
}

#[test]
fn new_project_draft_appears_in_sidebar_after_prompt_or_saved_draft() {
    let mut rt = runtime(AppState::new_with_fixtures());

    // Add a new project in demo mode -> opens empty draft, hidden from sidebar.
    open_add_project(&mut rt);
    click(&mut rt, "add-proj-src/0");
    type_text(&mut rt, "Rocket");
    press(&mut rt, Key::Enter);

    let draft_id = rt.state.selected_thread.clone().expect("draft thread");
    assert!(rt.state.draft_threads.contains(&draft_id));
    assert!(
        !in_lab_sidebar(&rt, &draft_id),
        "fresh new-project draft has no prompt so stays out of sidebar"
    );

    // Type a prompt and switch away -> saved unsent draft now appears in the sidebar.
    rt.update(|s, _| write(s, "Build the launch controller"));
    settle(&mut rt);
    // While still actively composing the brand-new draft, sidebar does not jump mid-typing.
    assert!(!in_lab_sidebar(&rt, &draft_id));
    rt.update(|s, _| s.select_thread("thr-rune-port".to_owned()));
    settle(&mut rt);
    assert!(
        in_lab_sidebar(&rt, &draft_id),
        "draft with a saved prompt stays visible in the sidebar after switching away"
    );

    // Return to that draft -> stays visible while editing; clear prompt & leave -> pruned.
    rt.update(|s, _| s.select_thread(draft_id.clone()));
    settle(&mut rt);
    assert!(in_lab_sidebar(&rt, &draft_id));
    rt.update(|s, _| {
        write(s, "");
        s.select_thread("thr-rune-port".to_owned());
    });
    settle(&mut rt);
    assert!(rt.state.thread_by_id(&draft_id).is_none());

    // Create another project and actually send a prompt -> immediately appears in the sidebar.
    open_add_project(&mut rt);
    click(&mut rt, "add-proj-src/0");
    type_text(&mut rt, "Orbiter");
    press(&mut rt, Key::Enter);
    let sent_draft = rt.state.selected_thread.clone().expect("orbiter draft");
    assert!(!in_lab_sidebar(&rt, &sent_draft));
    rt.update(|s, _| {
        write(s, "Design orbit planner");
        s.submit_composer();
    });
    settle(&mut rt);
    assert!(!rt.state.draft_threads.contains(&sent_draft));
    assert!(
        in_lab_sidebar(&rt, &sent_draft),
        "sending the first prompt promotes the thread into the sidebar"
    );
}

#[test]
fn local_folder_browse_navigates_creates_and_reuses_existing_project() {
    let (mut rt, sent) = live_configured();
    let existing_root = rt.state.projects[0].workspace_root.clone();
    let existing_id = rt.state.projects[0].id.clone();

    open_add_project(&mut rt);
    forget(&sent);

    // Typing `~/` directly in Sources jumps straight to LocalBrowse and requests filesystem.browse.
    type_text(&mut rt, "~/");
    assert_eq!(rt.state.add_project.step, AddProjectStep::LocalBrowse);
    let browse_req = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::BrowseFilesystem {
                request_id,
                partial_path,
                ..
            } => {
                assert_eq!(partial_path, "~/");
                Some(request_id)
            }
            _ => None,
        })
        .expect("BrowseFilesystem sent");

    apply(
        &mut rt,
        ClientEvent::FilesystemBrowsed {
            request_id: browse_req,
            result: Ok(FilesystemBrowseResult {
                parent_path: "/Users/demo".to_owned(),
                entries: vec![
                    FilesystemBrowseEntry {
                        name: "alpha".to_owned(),
                        full_path: "/Users/demo/alpha".to_owned(),
                    },
                    FilesystemBrowseEntry {
                        name: "beta".to_owned(),
                        full_path: "/Users/demo/beta".to_owned(),
                    },
                ],
            }),
        },
    );
    assert!(shows(&rt, "add-proj-dir/0"), ".. parent row rendered");
    assert!(shows(&rt, "add-proj-dir/1"), "alpha folder rendered");

    // Highlight `..` then `alpha`, press Enter -> browses into `~/alpha/`.
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.add_project.input.text, "~/alpha/");
    let alpha_req = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::BrowseFilesystem {
                request_id,
                partial_path,
                ..
            } if partial_path == "~/alpha/" => Some(request_id),
            _ => None,
        })
        .expect("browsed into ~/alpha/");

    apply(
        &mut rt,
        ClientEvent::FilesystemBrowsed {
            request_id: alpha_req,
            result: Ok(FilesystemBrowseResult {
                parent_path: "/Users/demo/alpha".to_owned(),
                entries: Vec::new(),
            }),
        },
    );

    // Type a brand-new folder leaf -> will_create_path becomes true; Enter submits CreateProject.
    type_text(&mut rt, "gamma");
    assert!(rt.state.add_project_will_create_path());
    press(&mut rt, Key::Enter);
    let created = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::CreateProject {
                project_id,
                title,
                workspace_root,
                create_workspace_root_if_missing,
            } => {
                assert_eq!(title, "gamma");
                assert_eq!(workspace_root, "~/alpha/gamma");
                assert!(create_workspace_root_if_missing);
                Some(project_id)
            }
            _ => None,
        })
        .expect("CreateProject sent");
    apply(
        &mut rt,
        ClientEvent::ProjectCreated {
            project_id: created.clone(),
            title: "gamma".to_owned(),
            workspace_root: "~/alpha/gamma".to_owned(),
            result: Ok(()),
        },
    );
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.active_thread().unwrap().project_id, created);

    // Re-adding an already-existing project path opens it directly without a CreateProject RPC.
    rt.update(|s, _| {
        s.open_modal(ActiveModal::AddProject);
        s.add_project_start_local_browse(Some(existing_root.clone()));
    });
    settle(&mut rt);
    forget(&sent);
    press(&mut rt, Key::Enter);
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::CreateProject { .. })),
        "existing project should be reused without CreateProject"
    );
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.active_thread().unwrap().project_id, existing_id);
}

#[test]
fn remote_clone_flow_handles_setup_required_github_lookup_and_git_url_back_navigation() {
    let (mut rt, sent) = live_configured();

    open_add_project(&mut rt);
    apply(
        &mut rt,
        ClientEvent::SourceControlDiscovered(Ok(github_discovery(false))),
    );
    forget(&sent);

    // Clicking unauthenticated GitHub row shows setup hint instead of opening clone.
    let gh_key = source_row_key(&rt, "github");
    click(&mut rt, &gh_key);
    assert_eq!(rt.state.add_project.step, AddProjectStep::Sources);
    assert!(
        rt.state
            .add_project
            .inline_error
            .as_deref()
            .is_some_and(|m| m.contains("gh auth login"))
    );

    // Now mark GitHub authenticated and walk through lookup -> destination -> clone.
    apply(
        &mut rt,
        ClientEvent::SourceControlDiscovered(Ok(github_discovery(true))),
    );
    click(&mut rt, &gh_key);
    assert!(matches!(
        rt.state.add_project.step,
        AddProjectStep::CloneRepository { ref source } if source == "github"
    ));

    // Trailing slash owner-only input shows inline error without hitting server.
    type_text(&mut rt, "demo/");
    press(&mut rt, Key::Enter);
    assert!(rt.state.add_project.inline_error.is_some());
    assert!(commands(&sent).is_empty());

    // Complete owner/repo -> sends LookupSourceControlRepository.
    type_text(&mut rt, "r3");
    press(&mut rt, Key::Enter);
    let lookup_id = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::LookupSourceControlRepository {
                request_id,
                provider,
                repository,
            } => {
                assert_eq!(provider, "github");
                assert_eq!(repository, "demo/r3");
                Some(request_id)
            }
            _ => None,
        })
        .expect("LookupSourceControlRepository sent");

    apply(
        &mut rt,
        ClientEvent::RepositoryLookedUp {
            request_id: lookup_id,
            provider: "github".to_owned(),
            result: Ok(SourceControlRepositoryInfo {
                provider: "github".to_owned(),
                name_with_owner: "demo/r3".to_owned(),
                url: "https://github.com/demo/r3.git".to_owned(),
                ssh_url: "git@github.com:demo/r3.git".to_owned(),
            }),
        },
    );
    assert!(matches!(
        rt.state.add_project.step,
        AddProjectStep::CloneDestination { .. }
    ));
    assert_eq!(rt.state.add_project.input.text, "~/src/r3");
    forget(&sent);

    // Escape steps back CloneDestination -> CloneRepository -> Sources.
    press(&mut rt, Key::Escape);
    assert!(matches!(
        rt.state.add_project.step,
        AddProjectStep::CloneRepository { .. }
    ));
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.add_project.step, AddProjectStep::Sources);

    // Git URL skips lookup and clones directly.
    let url_key = source_row_key(&rt, "url");
    click(&mut rt, &url_key);
    type_text(&mut rt, "anomalyco/rune");
    press(&mut rt, Key::Enter);
    assert!(matches!(
        rt.state.add_project.step,
        AddProjectStep::CloneDestination { ref remote_url, .. }
            if remote_url == "https://github.com/anomalyco/rune.git"
    ));
    assert_eq!(rt.state.add_project.input.text, "~/src/rune");
    forget(&sent);

    press(&mut rt, Key::Enter);
    let clone_req = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::StartProjectClone {
                request_id,
                title,
                remote_url,
                destination_path,
                ..
            } => {
                assert_eq!(title, "rune");
                assert_eq!(remote_url, "https://github.com/anomalyco/rune.git");
                assert_eq!(destination_path, "~/src/rune");
                Some(request_id)
            }
            _ => None,
        })
        .expect("StartProjectClone sent");

    apply(
        &mut rt,
        ClientEvent::ProjectCloneStarted {
            request_id: clone_req,
            result: Ok(Box::new(ProjectCloneStartResult {
                project_id: "proj-rune".to_owned(),
                cwd: "/Users/demo/src/rune".to_owned(),
                remote_url: "https://github.com/anomalyco/rune.git".to_owned(),
                repository: None,
            })),
        },
    );
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    let clone_draft = rt.state.selected_thread.clone().expect("draft opened");
    assert_eq!(rt.state.active_thread().unwrap().project_id, "proj-rune");
    assert!(
        !in_lab_sidebar(&rt, &clone_draft),
        "cloned project draft without prompt stays out of sidebar"
    );
}

#[test]
fn adding_project_from_draft_hero_switches_that_draft_to_the_new_project() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| s.start_new_draft_thread());
    settle(&mut rt);
    let draft_id = rt.state.selected_thread.clone().expect("draft thread");

    // Open Add Project from the draft hero native project popup menu.
    click(&mut rt, "draft-hero-project-trigger");
    pick_popup(&mut rt, "add-project");
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    assert_eq!(
        rt.state.add_project.for_draft_id.as_deref(),
        Some(draft_id.as_str())
    );

    click(&mut rt, "add-proj-src/0");
    type_text(&mut rt, "Draft Target");
    press(&mut rt, Key::Enter);

    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(draft_id.as_str()));
    let pid = rt.state.active_thread().unwrap().project_id.clone();
    assert_eq!(rt.state.project_for(&pid).unwrap().title, "Draft Target");
    assert!(
        !in_lab_sidebar(&rt, &draft_id),
        "draft stays out of sidebar until it has a prompt"
    );
}
