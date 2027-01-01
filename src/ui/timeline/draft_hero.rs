#![forbid(unsafe_code)]

use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::ui::composer::{composer, composer_width};
use crate::ui::thread_setup::{self, COMPACT_W, ProjectChoice, ThreadSetup};

static SETUP: ThreadSetup = ThreadSetup {
    project_choice_key: "draft-project-choice",
    no_project_key: "draft-hero-no-project-btn",
    mode_key: "draft-workspace-mode",
    local_key: "draft-hero-local-btn",
    worktree_key: "draft-hero-worktree-toggle",
    env_key: "draft-hero-env-label",
    env_menu: "draft-hero-env",
    runtime_key: "draft-hero-runtime-toggle",
    base: "draft-hero-base",
    open_project_menu: crate::ui::native_menus::open_draft_project_menu,
    start_without_project: |s| s.set_draft_thread_project(None),
    // Only the choice that isn't made yet can be pressed.
    set_worktree: |s, _| s.toggle_draft_thread_worktree(),
    toggle_base_menu: AppState::toggle_draft_base_menu,
    base_picker: |s| &mut s.draft_hero_base,
    set_base_ref: AppState::set_draft_thread_base_ref,
    focus_prompt: AppState::request_focus_composer,
    toggle_env_menu: |s| s.draft_hero_env_menu_open = !s.draft_hero_env_menu_open,
    close_env_menu: |s| s.draft_hero_env_menu_open = false,
    set_env: AppState::switch_draft_environment,
    toggle_runtime_mode: AppState::toggle_draft_thread_runtime_mode,
};

pub fn mount_draft_hero_base_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let picker = &s.draft_hero_base;
    if !picker.open || !s.is_active_thread_draft_hero() {
        return;
    }
    let Some(thr) = s.active_thread() else {
        return;
    };
    if !s.draft_thread_uses_worktree(&thr.id) {
        return;
    }
    thread_setup::base_branch_menu(
        &SETUP,
        picker,
        &s.resolve_worktree_base_ref(&thr.project_id, Some(&thr.id), None),
        &s.draft_base_pr_matches(&thr.id, &picker.search.text),
        &picker.matching_branches(s.draft_thread_base_ref_candidates(&thr.id)),
        k,
        layer,
    );
}

pub fn mount_draft_hero_env_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.draft_hero_env_menu_open && s.is_active_thread_draft_hero() {
        thread_setup::environment_menu(&SETUP, s, &s.environment.environment_id, k, layer);
    }
}

fn project_choice(s: &AppState, width: f32, k: &Kit) -> El {
    let thread = s.active_thread();
    let project = thread.and_then(|t| s.project_for(&t.project_id));
    let scratch = thread.is_some_and(|t| s.is_draft_thread_no_project(&t.id));
    let (key, label) = if scratch {
        ("draft-hero-choose-project-btn", "Choose a project")
    } else {
        ("draft-hero-project-trigger", project.map_or("Project", |p| p.title.as_str()))
    };
    let choice = ProjectChoice {
        key,
        label,
        chosen: !scratch,
        menu_open: s.draft_hero_project_menu_open,
        scratch,
        scratch_root: s.scratch_workspace_root.as_deref(),
        label_max_w: (width - 260.0).clamp(96.0, 320.0),
        width,
    };
    thread_setup::project_choice(&SETUP, &choice, k)
}

fn workspace_controls(s: &AppState, width: f32, k: &Kit) -> El {
    let Some(thr) = s.active_thread() else {
        return el();
    };
    let compact = width < COMPACT_W;
    let worktree = s.draft_thread_uses_worktree(&thr.id);
    let mode = (!s.is_draft_thread_no_project(&thr.id))
        .then(|| thread_setup::workspace_mode(&SETUP, worktree, k));
    let base = worktree.then(|| {
        let base = s.resolve_worktree_base_ref(&thr.project_id, Some(&thr.id), None);
        let max_w = if compact { (width - 335.0).max(60.0) } else { (width - 405.0).min(180.0) };
        let open = s.draft_hero_base.open;
        thread_setup::base_branch_button(&SETUP, &base, open, compact, max_w, k)
    });
    let host = s.draft_hero_environment_label();
    let several = s.live_environment_count() > 1;
    let host_label =
        (!worktree || !compact).then(|| thread_setup::environment_label(&host, several, k));
    let menu_open = s.draft_hero_env_menu_open;
    row()
        .key(format!("draft-hero-workspace-bar/{}", thr.id))
        .w_full()
        .max_w(crate::ui::custom::chat_column_w())
        .gap(8.0)
        .center_y()
        .children(mode)
        .children(base)
        .child(el().grow(1.0))
        .child(thread_setup::environment_button(&SETUP, host, host_label, several, menu_open, k))
        .child(thread_setup::runtime_mode_button(&SETUP, &thr.runtime_mode, k))
}

pub(super) fn render_new_thread_hero_canvas(s: &AppState, stage_w: f32, k: &Kit) -> El {
    let width = composer_width(stage_w);
    let hero_top = col()
        .key("draft-hero-top")
        .w_full()
        .grow(1.0)
        .min_h(96.0)
        .px(20.0)
        .pb(18.0)
        .gap(13.0)
        .items_center()
        .justify_end()
        .child(
            text("What should we work on?")
                .key("draft-hero-heading")
                .font(rune::TextStyle::new(if width < 520.0 { 23.0 } else { 27.0 }, 600.0).lh(34.0))
                .color(k.c.text_strong),
        )
        .child(project_choice(s, width, k));
    let hero_bottom = col()
        .key("draft-hero-bottom")
        .w_full()
        .grow(1.15)
        .min_h(44.0)
        .px(20.0)
        .items_center()
        .child(workspace_controls(s, width, k));
    col()
        .key("new-thread-hero")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .child(hero_top)
        .child(composer(s, stage_w, k))
        .child(hero_bottom)
}
