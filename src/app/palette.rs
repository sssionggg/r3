#![forbid(unsafe_code)]

use super::*;
use std::collections::HashSet;
use std::time::Instant;

use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::client::{ClientCommand, ThreadSearchOrigin};
use crate::custom::spec::{Place, Slot};
use crate::protocol::{ThreadSearchMatch, ThreadShell};
use crate::ui::prs_issues_view::PrLane;

/// Matches upstream `messageSearchTokens(query).long.length > 0`: server message search needs
/// at least one 3+ character alphanumeric token (or non-ASCII characters). Shorter queries still
/// search older settled thread titles when `olderSettledBefore` is passed with `titlesOnly: true`.
pub(super) fn query_has_message_search_token(query: &str) -> bool {
    !query.is_ascii()
        || query
            .split(|c: char| !c.is_alphanumeric())
            .any(|tok| tok.chars().count() >= 3)
}

fn match_rank(title: &str, query: &str) -> u8 {
    let title = title.to_ascii_lowercase();
    let normalized = title.strip_prefix('#').unwrap_or(&title);
    if title == query
        || title.split_whitespace().next() == Some(query)
        || normalized.split_whitespace().next() == Some(query)
    {
        0
    } else if title.starts_with(query) || normalized.starts_with(query) {
        1
    } else if title.split_whitespace().any(|word| word.starts_with(query)) {
        2
    } else if title.contains(query) {
        3
    } else if query.contains(' ')
        && query.split_whitespace().all(|term| title.contains(term))
    {
        4
    } else {
        5
    }
}

fn matched_pr_hint(thr: &ThreadShell, title_lower: &str, terms: &[&str]) -> Option<String> {
    if terms.is_empty() || terms.iter().all(|term| title_lower.contains(term)) {
        return None;
    }
    let pr = thr.active_pull_requests().into_iter().find(|pr| {
        let hay = format!(
            "#{} {} {} {}",
            pr.number,
            pr.number,
            pr.repository.to_ascii_lowercase(),
            pr.title.as_deref().unwrap_or("").to_ascii_lowercase(),
        );
        terms.iter().all(|term| hay.contains(term))
    })?;
    let title = pr.title.as_deref().map(str::trim).unwrap_or("");
    Some(if title.is_empty() {
        format!("PR: #{} {}", pr.number, pr.repository)
    } else {
        format!("PR: #{} {title}", pr.number)
    })
}

fn centered_palette_snippet(raw_snippet: &str, query: &str) -> String {
    let mut clean = String::with_capacity(raw_snippet.len().min(256));
    for word in raw_snippet.split_whitespace() {
        if !clean.is_empty() {
            clean.push(' ');
        }
        clean.push_str(word);
    }
    if clean.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = clean.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let mut first_hit: Option<usize> = None;
    for term in query
        .split_whitespace()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
    {
        let needle: Vec<char> = term.chars().collect();
        for i in 0..chars.len() {
            if lower[i..].starts_with(&needle) {
                first_hit = Some(first_hit.map_or(i, |prev| prev.min(i)));
                break;
            }
        }
    }
    let start = first_hit.map_or(0, |hit| hit.saturating_sub(24));
    let end = (start + 96).min(chars.len());
    let mut out = String::with_capacity(end.saturating_sub(start) + 4);
    if start > 0 {
        out.push('…');
    }
    for ch in &chars[start..end] {
        out.push(*ch);
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

struct StaticPaletteCmd(
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
    PaletteAction,
);

struct PaletteCmdBuilder<'a> {
    app: &'a AppState,
    has_active: bool,
    writable: bool,
    in_chat: bool,
    draft: bool,
    items: Vec<PaletteItem>,
}

impl<'a> PaletteCmdBuilder<'a> {
    fn new(app: &'a AppState) -> Self {
        Self {
            app,
            has_active: app.active_thread().is_some(),
            writable: app.can("orchestration:operate"),
            in_chat: app.on_threads_page() && !app.is_right_panel_maximized(),
            draft: app.is_active_thread_draft_hero(),
            items: Vec::new(),
        }
    }

    fn available(&self, action: &PaletteAction) -> bool {
        use PaletteAction::*;
        match action {
            OpenModal(ActiveModal::Recap(_)) => self.app.can("orchestration:read"),
            OpenNewWork => self.app.can_open_master_new_work(),
            OpenModal(ActiveModal::NewThread) => self.writable && self.app.has_active_project(),
            NewThreadNoProject => self.writable && self.app.scratch_workspace_root.is_some(),
            OpenModal(ActiveModal::AddProject) => self.writable,
            StopActiveThread
            | ToggleSettleThread
            | TogglePinThread
            | ToggleArchiveThread
            | SnoozeThreadPreset(_)
            | SnoozeThreadCustom
            | MoveThread { .. }
            | MoveThreadToProject { .. }
            | HandoffThread
            | ForkThread => self.writable && self.in_chat && !self.draft,
            RegenerateThreadTitle => {
                self.in_chat
                    && !self.draft
                    && self
                        .app
                        .active_thread()
                        .is_some_and(|t| self.app.can_regenerate_thread_title(t))
            }
            ToggleUnreadThread => {
                if self.app.is_master_page_active() {
                    self.app
                        .hub_unread_target()
                        .is_some_and(|target| self.app.can_toggle_hub_unread_target(&target))
                } else {
                    self.app.on_threads_page()
                        && self
                            .app
                            .unread_target_thread_id()
                            .and_then(|id| self.app.thread_by_id(id))
                            .is_some_and(|t| self.app.can_toggle_thread_unread(t))
                }
            }
            ShareGuestLink => self.app.can_share_guest_link() && self.in_chat && !self.draft,
            ToggleModelPicker | TogglePlanMode => self.writable && self.in_chat && self.has_active,
            StashDraft => {
                self.writable && self.in_chat && !self.app.composer.text.trim().is_empty()
            }
            ToggleVoiceDictation => self.writable && self.in_chat && cfg!(target_os = "macos"),
            OpenThreadFind | ToggleThreadWorkspaceCard => {
                self.in_chat && !self.draft && self.has_active
            }
            ToggleTerminal => self.app.terminal_host().is_some() || self.app.can("terminal:operate"),
            NewTerminal | RunScript(_) => self.in_chat && self.app.can_open_terminal(),
            ToggleSidebar
            | ToggleBoringSidebar
            | ToggleUsageStatusBar
            | ToggleRightPanel
            | ToggleRightPanelMaximized => !self.app.needs_connection(),
            ToggleMasterChatbox => !self.app.needs_connection(),
            StartFreshMasterThread => {
                !self.app.needs_connection() && self.app.master_thread_id().is_some()
            }
            StartGithubSetup => {
                !self.app.needs_connection() && self.app.can("orchestration:operate")
            }
            OpenRightPanelFiles
            | OpenRightPanelDiff
            | OpenRightPanelDetails
            | OpenRightPanelLinkedPrs => self.has_active,
            ToggleBrowser => self.has_active && (self.app.is_browser_visible() || self.app.can_browse()),
            CopyActiveReference => self.app.active_reference_copy().is_some(),
            CopyPrNumber => self.app.active_pr_number_for_copy().is_some(),
            RefreshShell | Disconnect => self.app.connection.is_live(),
            AskForUiChange => self.writable && !self.app.needs_connection(),
            _ => true,
        }
    }

    fn push_cmd(
        &mut self,
        id: &str,
        group: &'static str,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        shortcut: Option<&'static str>,
        action: PaletteAction,
    ) {
        if !self.available(&action) {
            return;
        }
        self.items.push(PaletteItem {
            id: id.to_owned(),
            group,
            title: title.into(),
            subtitle: subtitle.into(),
            project_title: None,
            badge: None,
            settled: false,
            shortcut,
            action,
        });
    }

    fn push_group(&mut self, group: &'static str, cmds: &[StaticPaletteCmd]) {
        for cmd in cmds {
            self.push_cmd(cmd.0, group, cmd.1, cmd.2, cmd.3, cmd.4.clone());
        }
    }
}

/// `⌥⌘↑` and `⌥⌘↓`, which move the open thread in the list.
pub fn is_move_thread_shortcut(ev: &KeyEvent) -> bool {
    matches!(ev.key, Key::Up | Key::Down)
        && ev.mods.cmd
        && ev.mods.alt
        && !ev.mods.shift
        && !ev.mods.ctrl
}

/// `⇧⌘I`, which opens the approvals inbox.
fn is_approvals_inbox_shortcut(ev: &KeyEvent) -> bool {
    ev.is_command('i') && ev.mods.shift && !ev.mods.alt
}

impl AppState {
    /// Intercepts sidebar toggle (`⌘B` when no composer text is selected) and thread-reorder keys
    /// (`⌥⌘↑`/`⌥⌘↓`) before focused editors handle them.
    pub fn handle_thread_list_key(&mut self, ev: &KeyEvent) -> bool {
        if self.has_blocking_modal() || self.is_master_new_work_popup_visible() {
            return false;
        }
        if is_move_thread_shortcut(ev) {
            if !self.on_threads_page()
                || self.is_terminal_focused()
                || self.sidebar_group_menu.is_some()
            {
                return false;
            }
            if ev.key == Key::Up {
                self.move_selected_thread_up();
            } else {
                self.move_selected_thread_down();
            }
            // At the end of the list too: it isn't for the text behind it.
            return true;
        }
        // Matches Electron's `sidebar.toggle` (`mod+b`): on macOS `⌘B` works even from a terminal,
        // while `Ctrl+B` stays with the terminal (e.g. tmux prefix). `⇧⌘B` is reserved for
        // `threadPanel.toggle` (thread details card).
        let plain_b = ev.is_command('b')
            && !ev.mods.shift
            && !ev.mods.alt
            && !(cfg!(target_os = "macos") && ev.mods.ctrl)
            && !(ev.mods.ctrl && self.is_terminal_focused());
        if !plain_b {
            return false;
        }
        let selected = |edit: &TextEdit| edit.focused && edit.anchor != edit.focus;
        if selected(&self.composer)
            || (self.is_master_surface_visible() && selected(&self.master.input))
            || self.side_chat_composers.values().any(selected)
        {
            return false;
        }
        self.toggle_thread_list();
        true
    }

    fn active_reference_copy(&self) -> Option<(String, &'static str)> {
        if self.is_master_page_active()
            && let Some(layer) = self.master_feed.sheet_stack.last()
        {
            return match &layer.kind {
                MasterSheetKind::PullRequest {
                    pr_key,
                    repository,
                    number,
                    ..
                } => {
                    let url = self
                        .active_pr_view
                        .as_ref()
                        .filter(|v| {
                            v.key.eq_ignore_ascii_case(pr_key)
                                || (v.number == *number
                                    && v.repository.eq_ignore_ascii_case(repository))
                        })
                        .and_then(OpenPullRequestView::link_url)
                        .or_else(|| {
                            layer
                                .pr
                                .as_deref()
                                .map(|p| p.url.trim())
                                .filter(|u| !u.is_empty())
                        });
                    url.map(|u| (u.to_owned(), "Copied PR link"))
                }
                MasterSheetKind::CustomEvent { event_id } => self
                    .custom_hub_event(event_id)
                    .and_then(|ev| ev.url.as_deref())
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                    .map(|u| (u.to_owned(), "Copied event link")),
                MasterSheetKind::Thread {
                    env_id, thread_id, ..
                } => {
                    let thr = self.thread_in_env(env_id, thread_id)?;
                    if let Some(pr) = thr
                        .active_pull_requests()
                        .into_iter()
                        .find(|pr| !pr.url.trim().is_empty())
                    {
                        return Some((pr.url, "Copied PR link"));
                    }
                    (!thr.id.is_empty()).then(|| (thr.id.clone(), "Copied thread ID"))
                }
                MasterSheetKind::Recap => None,
            };
        }
        if self.active_tab == WorkspaceTab::PullRequests {
            if self.pr_issues_subtab == 1 {
                if let Some(view) = &self.issue_view {
                    let url = view.entry.url.trim();
                    if !url.is_empty() {
                        return Some((url.to_owned(), "Copied issue link"));
                    }
                }
                return None;
            }
            if !self.pr_page_shows_only_list()
                && let Some(view) = &self.active_pr_view
                && (self.pr_page_key.as_deref() == Some(view.key.as_str())
                    || self.pr_page_detail_open)
                && let Some(url) = view.link_url()
            {
                return Some((url.to_owned(), "Copied PR link"));
            }
            return None;
        }
        if let Some(surface) = self.visible_right_panel_kind() {
            match surface {
                RightPanelSurfaceKind::Browser => {
                    if let Some(tab) = self.shown_browser_tab() {
                        let url = tab.url.trim();
                        if !url.is_empty() {
                            return Some((url.to_owned(), "Copied browser URL"));
                        }
                    }
                }
                RightPanelSurfaceKind::PullRequest(pr) => {
                    let url = self
                        .active_pr_view
                        .as_ref()
                        .filter(|v| v.number == pr.number)
                        .and_then(OpenPullRequestView::link_url)
                        .unwrap_or_else(|| pr.url.trim());
                    if !url.is_empty() {
                        return Some((url.to_owned(), "Copied PR link"));
                    }
                }
                RightPanelSurfaceKind::Files => {
                    if let Some(path) = self.selected_file.as_deref().filter(|p| !p.trim().is_empty()) {
                        return Some((path.to_owned(), "Copied file path"));
                    }
                }
                _ => {}
            }
        }
        let thr = self.active_thread()?;
        if let Some(pr) = thr
            .active_pull_requests()
            .into_iter()
            .find(|pr| !pr.url.trim().is_empty())
        {
            return Some((pr.url, "Copied PR link"));
        }
        if !thr.id.is_empty() {
            return Some((thr.id.clone(), "Copied thread ID"));
        }
        None
    }

    fn active_pr_number_for_copy(&self) -> Option<u64> {
        if self.is_master_page_active()
            && let Some(layer) = self.master_feed.sheet_stack.last()
        {
            return match &layer.kind {
                MasterSheetKind::PullRequest { number, .. } => Some(*number),
                MasterSheetKind::Thread {
                    env_id, thread_id, ..
                } => self
                    .thread_in_env(env_id, thread_id)
                    .and_then(|thr| thr.active_pull_requests().first().map(|pr| pr.number)),
                MasterSheetKind::CustomEvent { .. } | MasterSheetKind::Recap => None,
            };
        }
        if self.active_tab == WorkspaceTab::PullRequests {
            return (self.pr_issues_subtab == 0 && !self.pr_page_shows_only_list())
                .then(|| {
                    self.active_pr_view
                        .as_ref()
                        .filter(|v| {
                            self.pr_page_key.as_deref() == Some(v.key.as_str())
                                || self.pr_page_detail_open
                        })
                        .map(|v| v.number)
                })
                .flatten();
        }
        if let Some(RightPanelSurfaceKind::PullRequest(pr)) = self.visible_right_panel_kind() {
            return Some(pr.number);
        }
        self.active_thread()?
            .active_pull_requests()
            .first()
            .map(|pr| pr.number)
    }

    pub fn copy_active_reference(&mut self, tx: Option<&mut Tx>) -> bool {
        let Some((value, notice)) = self.active_reference_copy() else {
            return false;
        };
        if let Some(tx) = tx {
            tx.copy(value);
        } else {
            self.pending_copy = Some(value);
        }
        self.set_notice_banner(notice);
        true
    }

    pub fn copy_active_pr_number(&mut self, tx: Option<&mut Tx>) -> bool {
        let Some(number) = self.active_pr_number_for_copy() else {
            return false;
        };
        let label = format!("#{number}");
        if let Some(tx) = tx {
            tx.copy(label.clone());
        } else {
            self.pending_copy = Some(label.clone());
        }
        self.set_notice_banner(format!("Copied {label}"));
        true
    }

    /// Undoes (`⌘Z`) or redoes (`⇧⌘Z`) sidebar thread group moves and settle/archive changes
    /// when the user is on the Hub or Threads workspace and not blocked by a modal, menu,
    /// terminal, or remote browser page.
    pub fn handle_sidebar_group_undo_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.on_hub_workspace()
            || self.has_blocking_modal()
            || self.is_master_new_work_popup_visible()
            || self.sidebar_thread_menu.is_some()
            || self.sidebar_group_menu.is_some()
            || self.master_feed.context_menu_target.is_some()
            || self.master_feed.snooze_menu_target.is_some()
            || self.is_terminal_focused()
            || self.is_page_focused()
            || self.renaming_thread.is_some()
            || self.renaming_group.is_some()
            || self.citation_editor.is_some()
            || self.custom.is_typing()
            || !ev.is_command('z')
            || ev.mods.alt
        {
            return false;
        }
        if ev.mods.shift {
            if !self.can_redo_sidebar_group() {
                return false;
            }
            if !tx.key_repeat() {
                self.redo_sidebar_group_change();
            }
            return true;
        }
        if !self.can_undo_sidebar_group() {
            return false;
        }
        if !tx.key_repeat() {
            self.undo_sidebar_group_change();
        }
        true
    }

    pub fn open_modal(&mut self, modal: ActiveModal) {
        let modal = if modal == ActiveModal::NewThread
            && !self.has_active_project()
            && self.can("orchestration:operate")
        {
            ActiveModal::AddProject
        } else {
            modal
        };
        self.clear_active_tooltip();
        self.confirming_revoke_others = false;
        self.active_modal = modal;
        if !matches!(modal, ActiveModal::Recap(_)) {
            self.recaps.report = None;
        }
        self.model_picker_open = false;
        self.usage_bar.popover_open = false;
        self.host_pressure_popover_open = false;
        self.close_notifications_tray();
        if modal != ActiveModal::None {
            // The dialog has the keyboard now, and nothing hands it back while it is open.
            self.composer.focused = false;
            self.pending_focus_composer = false;
            self.pending_focus_composer_passes = 0;
        }
        match modal {
            ActiveModal::Recap(kind) => self.load_recap(kind, jiff::Zoned::now()),
            ActiveModal::Connect => {
                self.credential_visible = false;
                self.connect_error = None;
                if self.connect_tab == ConnectModalTab::Direct {
                    self.server_url.focused = true;
                } else if self.connect_tab == ConnectModalTab::Ssh {
                    self.ssh_host_input.focused = true;
                } else if self.cloud_account().is_none() {
                    self.cloud_email.focused = true;
                }
                if !self.suppress_auto_connect {
                    self.discover_local_servers();
                    self.discover_ssh_hosts();
                    if self.cloud_account().is_some() {
                        self.cloud_refresh_environments();
                    }
                }
                if self.connection.is_live() {
                    self.fetch_host_cloud_link_state();
                }
            }
            ActiveModal::NewThread => {
                self.new_thread_title = TextEdit::new("");
                self.new_thread_prompt = TextEdit::new("");
                self.new_thread_search = TextEdit::new("");
                self.new_thread_search.focused = true;
                self.new_thread_selected_idx = 0;
                self.new_thread_from_palette = false;
                self.pending_focus_key = Some("new-thread-search-input".to_owned());
            }
            ActiveModal::AddProject => {
                self.open_add_project_modal(None);
            }
            ActiveModal::CommandPalette => {
                self.palette_query = TextEdit::new("");
                self.palette_scope = PaletteScope::All;
                self.palette_query.focused = true;
                self.palette_selected_idx = 0;
                self.reset_palette_thread_search_state(true);
                self.pending_focus_key = Some("palette-search-input".to_owned());
                if !self.prs_loaded_once
                    && self.pull_requests.is_empty()
                    && !self.is_pr_env_rate_limited(None, std::time::Instant::now())
                {
                    let project_ids = self.tracked_pr_project_ids_in_env("");
                    if self.send_live(ClientCommand::LoadPullRequests {
                        state: "open".to_owned(),
                        project_id: None,
                        project_ids,
                        limit: 99,
                        cursors: std::collections::HashMap::new(),
                        page: 0,
                        merge: true,
                        refresh_epoch: 0,
                    }) {
                        self.prs_loaded_once = true;
                        self.pr_last_refreshed_at = Some(std::time::Instant::now());
                    }
                }
                if !self.issues_loaded_once
                    && self.issues.is_empty()
                    && !self.is_issue_env_rate_limited(None, std::time::Instant::now())
                    && let Some(exclude_project_ids) = self.excluded_issue_projects_for_env(None)
                    && self.send_live(ClientCommand::LoadIssues {
                        state: "open".to_owned(),
                        project_id: None,
                        exclude_project_ids,
                        limit: 50,
                        merge: true,
                        refresh_epoch: 0,
                    })
                {
                    self.issues_loaded_once = true;
                    self.issue_last_refreshed_at = Some(std::time::Instant::now());
                }
            }
            ActiveModal::ReviewApproval
            | ActiveModal::PreparingScratch
            | ActiveModal::ApprovalsInbox
            | ActiveModal::CustomSnooze
            | ActiveModal::NewGroup
            | ActiveModal::LinkEnvironment
            | ActiveModal::LinkSeveral
            | ActiveModal::None => {}
            ActiveModal::Wrapped => {
                self.ensure_wrapped_history_loaded();
            }
            ActiveModal::Settings => {
                self.settings_search = TextEdit::new("");
                self.settings_search.focused = true;
                if self.can("access:read") {
                    self.send_live(ClientCommand::SubscribeAuthAccess);
                }
                self.refresh_all_peer_links();
                self.send_live(ClientCommand::FetchHostCloudLinkState);
                self.refresh_guest_shares();
            }
        }
    }

    pub fn close_modals(&mut self) {
        if self.active_modal != ActiveModal::None
            || self.annotating_image.is_some()
            || self.image_lightbox.is_some()
        {
            self.pending_cold_trim = true;
        }
        self.clear_active_tooltip();
        self.close_connect();
        self.settings_search.focused = false;
        self.confirming_revoke_others = false;
        self.peer_link_dialog = None;
        self.link_several_dialog = None;
        self.draft_hero_env_menu_open = false;
        self.add_project.input.focused = false;
        self.custom.deleted_theme = None;
        self.pending_scratch = None;
        self.recaps.report = None;
        self.active_modal = ActiveModal::None;
        self.reset_palette_thread_search_state(true);
        self.runtime_requests.review = None;
        self.pending_guest_share = None;
        self.thread_handoff_dialog = None;
        self.model_picker_open = false;
        self.usage_bar.popover_open = false;
        self.host_pressure_popover_open = false;
        self.close_notifications_tray();
        self.model_picker_permissions_open = false;
        self.composer_stash_menu_open = false;
        self.project_scope_menu_open = false;
        self.pr_project_menu_open = false;
        self.pr_sort_menu_open = false;
        self.pr_confirm_merge = None;
        self.confirm_end_terminal = None;
        self.close_pr_merge_menu();
        self.close_pr_reply();
        self.right_panel_add_menu_open = false;
        self.pending_delete = None;
        self.pending_rollback = None;
        self.cancel_commit();
        self.close_pr_review();
        self.cancel_close_pr();
        self.search_history_open = false;
        self.dismiss_pr_hover_card();
        self.dismiss_pr_link_hover_card();
        self.end_rename_thread();
        self.end_rename_group();
        self.annotating_image = None;
        self.image_lightbox = None;
        self.sidebar_group_menu = None;
        self.sidebar_thread_menu = None;
        self.sidebar_snooze_menu_thread = None;
        self.master_feed.snooze_menu_target = None;
        self.master_feed.context_menu_target = None;
        self.custom_snooze = None;
        self.new_group_dialog = None;
        self.draft_hero_project_menu_open = false;
        self.draft_hero_base.close();
        self.stop_citation_speech_if_active();
        self.citation_editor = None;
        self.new_task.close_menus();
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
        self.thread_card_menu = None;
        self.resume_workspace_focus();
    }

    /// Rune saves the focused path on modal entry, even across dialog replacements.
    /// Uncovering the composer isn't a new mount and mustn't override that return.
    pub fn resume_workspace_focus(&mut self) {
        self.was_chat_composer_visible = self.is_chat_composer_on_screen();
    }

    /// Unmount runs after Rune has tried the original path. Use the visible
    /// workspace's input only when that path is gone and no action took focus.
    pub fn after_modal_closed(&mut self, tx: &mut Tx) {
        if self.has_blocking_modal() {
            return;
        }
        self.resume_workspace_focus();
        if self.is_master_new_work_popup_visible() {
            self.master_feed.new_work.input.focused = true;
            tx.focus_when_shown(super::MASTER_NEW_WORK_INPUT_KEY, false);
            return;
        }
        if tx.focused().is_some() || self.pending_focus_key.is_some() {
            return;
        }
        if self.is_chat_composer_on_screen() {
            tx.focus("composer-input", false);
        } else if self.is_right_panel_maximized() {
            tx.focus_next_in("right-panel-root", false);
        }
    }

    fn palette_commands(&self) -> Vec<PaletteItem> {
        use PaletteAction::*;
        let cmd = StaticPaletteCmd;
        let active = self.active_thread();
        let mut b = PaletteCmdBuilder::new(self);

        // Quick actions
        b.push_group("Actions", &[
            cmd("cmd-new-thread", "New thread in…",
                "Pick a project and launch a new agent thread", Some("⇧⌘O"), OpenModal(ActiveModal::NewThread)),
            cmd("cmd-new-work", "New work",
                "Start a thread in the background or open it, over any tab", Some("⌘N"), OpenNewWork),
            cmd("cmd-new-thread-no-project", "New thread without a project",
                "Start a scratch thread immediately", Some("⌥⌘N"), NewThreadNoProject),
            cmd("cmd-add-project", "Add project…",
                "Register a workspace folder on the connected server", None, OpenModal(ActiveModal::AddProject)),
        ]);

        // Hub orchestrator actions
        b.push_group("Hub", &[
            cmd("cmd-master-toggle", "Ask Hub / Toggle Hub chatbox",
                "Open or minimize the floating Hub chatbox", Some("⌘."), ToggleMasterChatbox),
            cmd("cmd-master-fresh", "Start fresh Hub thread",
                "Start a fresh Hub thread on your next message", None, StartFreshMasterThread),
            cmd("cmd-github-hub", "Set up GitHub → Hub",
                "Ask an agent to set up GitHub webhooks or automations for Hub", None, StartGithubSetup),
        ]);
        if self.is_master_page_active()
            && let Some(target) = self.hub_unread_target()
        {
            let is_unread = self.is_hub_unread_target_unread(&target);
            let (title, subtitle) = match target {
                super::HubUnreadTarget::Thread { .. } => (
                    if is_unread { "Mark thread read" } else { "Mark thread unread" },
                    "Mark this thread as unread or read",
                ),
                super::HubUnreadTarget::CustomEvent { .. } => (
                    if is_unread { "Mark event read" } else { "Mark event unread" },
                    "Mark this Hub event as unread or read",
                ),
            };
            b.push_cmd(
                "cmd-mark-unread",
                "Hub",
                title,
                subtitle,
                Some("⇧⌘U"),
                ToggleUnreadThread,
            );
        }

        // Active thread actions (Electron CommandPalette parity)
        if let Some(thr) = active {
            if thr.is_busy() {
                b.push_cmd(
                    "cmd-stop-run", "Current thread", "Stop active turn",
                    "Interrupt the currently running agent turn", None, StopActiveThread,
                );
            }
            b.push_cmd(
                "cmd-model-picker", "Current thread", "Switch model & reasoning effort…",
                format!("Current: {}", self.model_name(&thr.model_selection)),
                Some("⇧⌘M"), ToggleModelPicker,
            );
            let plan_title = if thr.interaction_mode == "plan" { "Switch to Build mode" } else { "Switch to Plan mode" };
            let settle_title = if thr.is_settled() { "Reopen thread" } else { "Settle thread" };
            let unread_target = self
                .unread_target_thread_id()
                .and_then(|id| self.thread_by_id(id));
            let unread_is_side_chat = unread_target.is_some_and(ThreadShell::is_side_chat);
            let unread_title = match (
                unread_target.is_some_and(|t| self.is_thread_unread(t)),
                unread_is_side_chat,
            ) {
                (true, true) => "Mark side chat read",
                (false, true) => "Mark side chat unread",
                (true, false) => "Mark thread read",
                (false, false) => "Mark thread unread",
            };
            let unread_subtitle = if unread_is_side_chat {
                "Mark this side chat as unread or read"
            } else {
                "Mark this thread as unread or read"
            };
            let pin_title = if thr.is_pinned() { "Unpin thread" } else { "Pin thread" };
            let archive_title = if thr.is_archived() { "Unarchive thread" } else { "Archive thread" };
            let voice_title = if self.speech_listening { "Stop voice dictation" } else { "Start voice dictation" };
            b.push_group("Current thread", &[
                cmd("cmd-plan-mode", plan_title, "Toggle between building and planning", Some("⇧⌘A"), TogglePlanMode),
                cmd("cmd-settle", settle_title, "Move active thread to or from the Settled shelf", Some("⇧⌘S"), ToggleSettleThread),
            ]);
            if !self.is_master_page_active() {
                b.push_cmd(
                    "cmd-mark-unread",
                    "Current thread",
                    unread_title,
                    unread_subtitle,
                    Some("⇧⌘U"),
                    ToggleUnreadThread,
                );
            }
            b.push_group("Current thread", &[
                cmd("cmd-snooze-1h", "Snooze thread for 1 hour", "Hide until later in the Snoozed shelf", None, SnoozeThreadPreset("1h")),
                cmd("cmd-snooze-tomorrow", "Snooze thread until tomorrow", "Wake tomorrow at 9:00 AM", None, SnoozeThreadPreset("tomorrow")),
                cmd("cmd-snooze-custom", "Snooze thread until…", "Type a time, such as 1h30m, 14:30 or tomorrow 09:00", None, SnoozeThreadCustom),
            ]);
            for (up, id, title, shortcut) in [
                (true, "cmd-move-thread-up", "Move thread up", "⌥⌘↑"),
                (false, "cmd-move-thread-down", "Move thread down", "⌥⌘↓"),
            ] {
                if self.can_move_thread(&thr.id, up) {
                    b.push_cmd(
                        id,
                        "Current thread",
                        title,
                        "Change its place in the thread list",
                        Some(shortcut),
                        MoveThread { up },
                    );
                }
            }
            b.push_group("Current thread", &[
                cmd("cmd-pin", pin_title, "Keep this thread pinned at the top of the sidebar", Some("⇧⌘P"), TogglePinThread),
                cmd("cmd-popout-thread", "Pop out thread in new window", "Open this conversation in a live-synced secondary window", None, PopOutActiveThread),
                cmd("cmd-regenerate-title", "Regenerate thread title", "Ask the server to generate a fresh title for this thread", None, RegenerateThreadTitle),
                cmd("cmd-copy-reference", "Copy link or reference", "Copy the open PR, issue, browser URL, file path, or thread ID", Some("⇧⌘C"), CopyActiveReference),
                cmd("cmd-copy-pr-number", "Copy pull request number", "Copy the active pull request's #number", Some("⇧⌘K"), CopyPrNumber),
                cmd("cmd-fork", "Fork thread", "Branch a new conversation from this thread", None, ForkThread),
                cmd("cmd-linked-prs", "Show linked pull requests", "Open linked PRs in the right panel", None, OpenRightPanelLinkedPrs),
                cmd("cmd-guest-share", "Share with guest…", "Create a 24-hour guest link (watch and propose messages)", None, ShareGuestLink),
                cmd("cmd-archive", archive_title, "Move thread to the Archived shelf", None, ToggleArchiveThread),
                cmd("cmd-find-in-thread", "Find in thread", "Search messages and tool output in the current thread", Some("⌘F"), OpenThreadFind),
                cmd("cmd-stash-draft", "Stash current draft", "Save composer draft to the draft stash for later", Some("⌘S"), StashDraft),
                cmd("cmd-voice-dictation", voice_title, "Dictate directly into the composer using macOS Speech", Some("⇧⌘D"), ToggleVoiceDictation),
            ]);
            if self.can_move_thread_workspace(thr) {
                for (pid, label) in self.move_thread_destinations(thr) {
                    let id = format!(
                        "cmd-move-project-{}",
                        pid.as_deref().unwrap_or("scratch")
                    );
                    b.push_cmd(
                        &id,
                        "Current thread",
                        format!("Move thread to {label}"),
                        "Files don't move",
                        None,
                        MoveThreadToProject { project_id: pid },
                    );
                }
            }
            if self.can_handoff_thread(thr) {
                b.push_cmd(
                    "cmd-handoff-thread",
                    "Current thread",
                    "Move thread to another machine…",
                    "Hand off this thread to a linked environment",
                    None,
                    HandoffThread,
                );
            }
        }

        let scope = self.right_panel_scope_key();
        if self.closed_right_panel_tabs.iter().any(|(closed_in, _)| *closed_in == scope) {
            b.push_cmd(
                "cmd-reopen-closed-tab", "Panels", "Reopen closed panel tab",
                "Restore the most recently closed right-panel tab", Some("⇧⌘T"), ReopenClosedPanelTab,
            );
        }

        // Right panel & layout controls
        let rp_title = if self.is_right_panel_open() { "Close right panel" } else { "Open right panel" };
        let rp_max_title = if self.is_right_panel_maximized() { "Restore split right panel" } else { "Maximize right panel" };
        b.push_group("Panels", &[
            cmd("cmd-tab-diff", "Open diff", "Unified & Split diff viewer beside chat", Some("⌘D"), OpenRightPanelDiff),
            cmd("cmd-tab-files", "Open files", "Browse, edit & search workspace files", Some("⌘6"), OpenRightPanelFiles),
            cmd("cmd-tab-browser", "Toggle browser", "Open or close the in-app browser panel", Some("⇧⌘J"), ToggleBrowser),
            cmd("cmd-right-panel", rp_title, "Diff, Files, Pull requests, Browser, and Terminal tabs", Some("⌥⌘B"), ToggleRightPanel),
            cmd("cmd-right-panel-max", rp_max_title, "Expand or restore the right panel width", Some("⌥⌘E"), ToggleRightPanelMaximized),
            cmd("cmd-right-panel-details", "Open thread and Git details", "Environment, thread actions, branches & commits", None, OpenRightPanelDetails),
            cmd("cmd-thread-card", "Toggle thread details", "Show or hide floating machine, branch & changes card", Some("⇧⌘B"), ToggleThreadWorkspaceCard),
            cmd("cmd-terminal", "Toggle terminal", "Open or hide server-hosted PTY shell", Some("⌘J"), ToggleTerminal),
            cmd("cmd-new-terminal", "New terminal", "Open one more terminal for this thread", None, NewTerminal),
            cmd("cmd-sidebar", "Toggle thread list", "Show or hide the list of threads", Some("⌘B"), ToggleSidebar),
        ]);

        for script in self.project_scripts() {
            b.push_cmd(
                &format!("cmd-run-script/{}", script.id), "Project scripts",
                format!("Run {}", script.name),
                script.command.lines().next().unwrap_or_default(), None, RunScript(script.id.clone()),
            );
        }

        // Navigation & Settings
        b.push_group("Navigation", &[
            cmd("cmd-tab-hub", "Open Hub", "Live stream, Needs you actions, and thread workspace", Some("⌘1"), SwitchTab(WorkspaceTab::Master)),
            cmd("cmd-tab-prs", "Open pull requests and issues", "Review PRs, CI checks, and linked issues", Some("⌘2"), SwitchTab(WorkspaceTab::PullRequests)),
            cmd("cmd-tab-automations", "Open automations", "Review workflows and scheduled tasks", Some("⌘3"), SwitchTab(WorkspaceTab::Automations)),
            cmd("cmd-tab-usage", "Open usage and costs", "Token volume, cache savings, and spend by model", Some("⌘4"), SwitchTab(WorkspaceTab::Usage)),
            cmd("cmd-approvals-inbox", "Open approvals inbox", "Approvals, questions and secrets that wait on you, in every thread", Some("⇧⌘I"), OpenModal(ActiveModal::ApprovalsInbox)),
            cmd("cmd-daily-recap", "Daily update", "Recap yesterday and see what's ahead", None, OpenModal(ActiveModal::Recap(RecapKind::Daily))),
            cmd("cmd-weekly-recap", "Weekly recap", "See last week's activity, token usage and costs, or share a recap", None, OpenModal(ActiveModal::Recap(RecapKind::Weekly))),
            cmd("cmd-wrapped", "Year in review (Wrapped)", "Annual summary of prompts, threads, top models, and spend", None, OpenModal(ActiveModal::Wrapped)),
        ]);
        for (id, panel) in &self.custom.look.spec.panels {
            if panel.place == Place::Slot(Slot::Page) {
                b.push_cmd(
                    &format!("cmd-ui-page-{id}"), "Navigation", format!("Open {}", panel.title(id)),
                    "A page of your own", None, OpenPanelPage(id.clone()),
                );
            }
        }
        let sidebar_title = if self.boring_sidebar_enabled {
            "Group threads by activity"
        } else {
            "Group threads by project"
        };
        let usage_bar_title = if self.persisted.show_usage_status_bar {
            "Hide usage status bar"
        } else {
            "Show usage status bar"
        };
        b.push_group("Settings", &[
            cmd("cmd-boring-sidebar", sidebar_title, "Switch between thread cards and project folders", None, ToggleBoringSidebar),
            cmd("cmd-usage-status-bar", usage_bar_title, "Show or hide the bottom usage bar (hiding shows a compact pill beside Usage)", None, ToggleUsageStatusBar),
            cmd("cmd-connect", "Connect an environment…", "Local server, pairing link, or T3 Connect", Some("⇧⌘,"), OpenModal(ActiveModal::Connect)),
            cmd("cmd-settings", "Open settings", "Theme, providers, models, and keybindings", Some("⌘,"), OpenModal(ActiveModal::Settings)),
            cmd("cmd-theme", "Switch between light and dark", "A theme that is only one of them makes way for r3’s own", Some("⌥⇧⌘A"), ToggleTheme),
            cmd("cmd-refresh", "Refresh workspace", "Reload projects, threads, and Git status", None, RefreshShell),
            cmd("cmd-local-server", "Start managed local server", "Start a private server on this computer", None, StartLocalServer),
            cmd("cmd-disconnect", "Disconnect from server", "Close active session and clear workspace", None, Disconnect),
        ]);
        for server in self.server_choices() {
            let title = if server.listed { "Hide threads of" } else { "List threads of" };
            b.push_cmd(
                &format!("cmd-list-server/{}", server.id), "Settings",
                format!("{title} {}", server.label),
                "The thread list can have those of all your servers", None,
                ListServer { id: server.id, listed: !server.listed },
            );
        }
        b.push_group("Customize", &[
            cmd("cmd-ui-ask", "Change how r3 looks or works…", "Tell an agent what you want and watch this window change", None, AskForUiChange),
            cmd("cmd-ui-settings", "Review customizations & themes", "Themes, everything changed about r3, its history, and the way back", Some("⌥⌘A"), OpenCustomize),
        ]);
        if !self.custom.doc.is_empty() {
            let toggle_title = if self.custom.off { "Turn customizations on" } else { "Turn customizations off" };
            b.push_cmd(
                "cmd-ui-toggle", "Customize", toggle_title,
                "Switch between your r3 and r3 as it ships", Some("⌥⇧⌘U"), ToggleCustomizations,
            );
        }
        if let Some(last) = self.custom.history.last() {
            b.push_cmd("cmd-ui-undo", "Customize", "Undo the last customization", last.name.clone(), None, UndoUiChange);
        }
        let full_access = self.persisted.panel_permissions.full_access;
        if full_access || !self.custom.doc.spec.panels.is_empty() {
            let access_title = if full_access { "Have panels ask first" } else { "Give panels full access…" };
            b.push_cmd(
                "cmd-panel-access", "Customize", access_title,
                "Whether panels ask before they act or connect to websites", None, SetPanelFullAccess(!full_access),
            );
        }

        b.items
    }

    pub fn effective_palette_scope(&self) -> PaletteScope {
        if self.palette_query.text.trim_start().starts_with('>') {
            PaletteScope::Commands
        } else {
            self.palette_scope
        }
    }

    pub fn set_palette_scope(&mut self, scope: PaletteScope, tx: &mut Tx) {
        if let Some(query) = self.palette_query.text.trim_start().strip_prefix('>') {
            self.palette_query = TextEdit::new(query.trim_start());
        }
        self.palette_scope = scope;
        self.palette_query.focused = true;
        self.palette_selected_idx = 0;
        self.sync_palette_thread_search();
        if scope == PaletteScope::Files {
            self.ensure_file_index();
            self.look_for_files();
        } else if scope == PaletteScope::Issues
            && !self.issues_loaded_once
            && self.issues.is_empty()
            && !self.is_issue_env_rate_limited(None, std::time::Instant::now())
            && self.send_live(ClientCommand::LoadIssues {
                state: "open".to_owned(),
                project_id: None,
                exclude_project_ids: Vec::new(),
                limit: 50,
                merge: true,
                refresh_epoch: 0,
            })
        {
            self.issues_loaded_once = true;
            self.issue_last_refreshed_at = Some(std::time::Instant::now());
        }
        tx.focus("palette-search-input", false);
        tx.scroll_to_y("palette-scroll", 0.0);
    }

    /// Query currently eligible for Command Palette server-side thread & message search.
    pub fn palette_thread_search_query(&self) -> Option<String> {
        if self.active_modal != ActiveModal::CommandPalette {
            return None;
        }
        if !matches!(
            self.effective_palette_scope(),
            PaletteScope::All | PaletteScope::Threads
        ) {
            return None;
        }
        let query = self.palette_query.text.trim();
        (query.chars().count() >= 2).then(|| query.to_owned())
    }

    pub fn is_palette_thread_search_pending(&self) -> bool {
        self.palette_thread_search_pending
            || self
                .other_servers
                .list()
                .iter()
                .any(|o| o.live.palette_thread_search_pending)
    }

    pub(super) fn reset_palette_thread_search_state(&mut self, count_dispatched: bool) -> bool {
        let pooled_had = self.other_servers.list().iter().any(|o| {
            o.live.palette_thread_search_pending
                || !o.live.palette_thread_search_matches.is_empty()
                || !o.live.palette_thread_search_extra_threads.is_empty()
        });
        let had = pooled_had
            || self.palette_thread_search_pending
            || self.palette_thread_search_error.is_some()
            || (count_dispatched && !self.palette_thread_search_last_dispatched.is_empty())
            || !self.palette_thread_search_matches.is_empty()
            || !self.palette_thread_search_extra_threads.is_empty();
        self.palette_thread_search_last_dispatched.clear();
        self.palette_thread_search_pending = false;
        self.palette_thread_search_error = None;
        self.palette_thread_search_matches.clear();
        self.palette_thread_search_extra_threads.clear();
        if pooled_had {
            for other in self.other_servers.list_mut() {
                other.live.palette_thread_search_pending = false;
                other.live.palette_thread_search_matches.clear();
                other.live.palette_thread_search_extra_threads.clear();
            }
        }
        had
    }

    pub(super) fn lose_palette_thread_search(&mut self) {
        if std::mem::take(&mut self.palette_thread_search_pending) {
            self.palette_thread_search_error =
                Some("The connection dropped before older threads were searched.".to_owned());
        }
    }

    /// Synchronizes Command Palette query with server-side `orchestration.searchThreads` across
    /// the focused server and all live pooled servers so older settled threads (omitted from shell
    /// snapshots) and message matches appear in `⌘K`.
    pub fn sync_palette_thread_search(&mut self) -> bool {
        let Some(query) = self.palette_thread_search_query() else {
            return self.reset_palette_thread_search_state(true);
        };
        if query == self.palette_thread_search_last_dispatched {
            return false;
        }
        self.palette_thread_search_matches.clear();
        self.palette_thread_search_extra_threads.clear();
        self.send_palette_thread_search(query)
    }

    pub fn retry_palette_thread_search(&mut self) -> bool {
        let Some(query) = self.palette_thread_search_query() else {
            return false;
        };
        self.send_palette_thread_search(query)
    }

    pub(super) fn send_palette_search_to_other_server(&mut self, server_id: &str) {
        let Some(query) = self.palette_thread_search_query() else {
            return;
        };
        let titles_only = !query_has_message_search_token(&query);
        if let Some(other) = self.other_servers.get_mut(server_id)
            && other.reach == super::Reach::Live
            && let Some(bridge) = other.bridge.as_ref()
        {
            other.live.palette_thread_search_matches.clear();
            other.live.palette_thread_search_extra_threads.clear();
            other.live.palette_thread_search_pending = true;
            let other_before = other.live.older_settled.as_ref().map(|s| s.before.clone());
            bridge.send(ClientCommand::SearchThreads {
                query,
                project_ids: None,
                environment_label: Some(other.label.clone()),
                older_settled_before: other_before,
                titles_only,
                origin: ThreadSearchOrigin::Palette,
            });
        }
    }

    fn send_palette_thread_search(&mut self, query: String) -> bool {
        self.palette_thread_search_pending = false;
        self.palette_thread_search_last_dispatched = query.clone();
        self.palette_thread_search_error = None;
        let titles_only = !query_has_message_search_token(&query);
        let environment_label = (!self.environment.label.is_empty())
            .then(|| self.environment.label.clone());
        let older_settled_before = self.older_settled.as_ref().map(|s| s.before.clone());
        let mut any_sent = false;
        if self.send_live(ClientCommand::SearchThreads {
            query: query.clone(),
            project_ids: None,
            environment_label,
            older_settled_before,
            titles_only,
            origin: ThreadSearchOrigin::Palette,
        }) {
            self.palette_thread_search_pending = true;
            any_sent = true;
        }
        for other in self.other_servers.list_mut() {
            other.live.palette_thread_search_matches.clear();
            other.live.palette_thread_search_extra_threads.clear();
            if other.reach == super::Reach::Live
                && let Some(bridge) = other.bridge.as_ref()
            {
                other.live.palette_thread_search_pending = true;
                let other_before = other.live.older_settled.as_ref().map(|s| s.before.clone());
                bridge.send(ClientCommand::SearchThreads {
                    query: query.clone(),
                    project_ids: None,
                    environment_label: Some(other.label.clone()),
                    older_settled_before: other_before,
                    titles_only,
                    origin: ThreadSearchOrigin::Palette,
                });
                any_sent = true;
            } else {
                other.live.palette_thread_search_pending = false;
            }
        }
        any_sent
    }

    pub fn palette_items(&self) -> Vec<PaletteItem> {
        let scope = self.effective_palette_scope();
        if scope == PaletteScope::Files {
            return self.palette_files();
        }
        let q = self.palette_query.text.trim();
        let q = q
            .strip_prefix('>')
            .unwrap_or(q)
            .trim_start()
            .to_ascii_lowercase();
        let terms: Vec<&str> = q.split_whitespace().collect();
        let matches_terms = |hay: &str| terms.iter().all(|term| hay.contains(term));
        let mut items = Vec::new();
        if matches!(scope, PaletteScope::All | PaletteScope::Commands) {
            items = self.palette_commands();
            if !q.is_empty() {
                items.retain(|it| {
                    matches_terms(
                        &format!(
                            "{} {} {} {}",
                            it.title,
                            it.subtitle,
                            it.group,
                            it.shortcut.unwrap_or_default()
                        )
                        .to_ascii_lowercase(),
                    )
                });
                for group in items.chunk_by_mut(|a, b| a.group == b.group) {
                    group.sort_by_cached_key(|it| match_rank(&it.title, &q));
                }
            }
        }
        // Rank the full set of matches *before* limiting each category. Otherwise
        // an exact title or issue number could be buried behind newer partial matches.
        let add_results =
            |items: &mut Vec<PaletteItem>,
             kind,
             preview,
             append: fn(&Self, &mut Vec<PaletteItem>, &[&str], usize)| {
                if scope != PaletteScope::All && scope != kind {
                    return;
                }
                let limit = match scope {
                    PaletteScope::All if q.is_empty() => preview,
                    PaletteScope::All => 24,
                    _ => 64,
                };
                let start = items.len();
                append(self, items, &terms, limit);
                if !q.is_empty() {
                    items[start..].sort_by_cached_key(|it| match_rank(&it.title, &q));
                    items.truncate(start + limit);
                }
            };
        add_results(&mut items, PaletteScope::Threads, 6, Self::append_palette_threads);
        if matches!(scope, PaletteScope::All | PaletteScope::Threads) && !q.is_empty() {
            let msg_limit = if scope == PaletteScope::All { 12 } else { 24 };
            self.append_palette_message_matches(&mut items, &q, msg_limit);
        }
        add_results(&mut items, PaletteScope::PullRequests, 3, Self::append_palette_prs);
        add_results(&mut items, PaletteScope::Issues, 2, Self::append_palette_issues);
        if q.is_empty() {
            // Make switching conversations reachable without paging past every command.
            items.sort_by_key(|it| match it.group {
                "Actions" => 0,
                "Threads" => 1,
                "Navigation" => 2,
                _ => 3,
            });
        } else {
            // Prefer a named item (especially a PR or issue number) to incidental
            // matches in subtitles and thread metadata. Keep other groups together.
            if let Some((best, _)) = items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.group != "In messages")
                .min_by_key(|(_, it)| match_rank(&it.title, &q))
                && best > 0
                && match_rank(&items[best].title, &q) < match_rank(&items[0].title, &q)
            {
                let mut top = items.remove(best);
                top.group = "Top result";
                items.insert(0, top);
            }
        }
        let mut seen = HashSet::with_capacity(items.len());
        items.retain(|item| seen.insert(item.id.clone()));
        items
    }

    fn append_palette_threads(&self, items: &mut Vec<PaletteItem>, terms: &[&str], limit: usize) {
        // Threads jump list: filter ALL active, pinned, snoozed, settled (including server-fetched
        // older settled rows), side-chat, and archived threads BEFORE slicing so older settled
        // threads are never dropped by a recency cap.
        struct Candidate<'a> {
            thr: &'a ThreadShell,
            proj_name: &'a str,
            server_id: Option<&'a str>,
            server_label: Option<&'a str>,
            server_title_extra: bool,
        }
        let mut seen_tids: HashSet<&str> = HashSet::new();
        let mut candidates: Vec<Candidate<'_>> = Vec::new();
        for (thr, from_palette_extra) in self
            .threads
            .iter()
            .map(|t| (t, false))
            .chain(self.archived_threads.iter().map(|t| (t, false)))
            .chain(self.palette_thread_search_extra_threads.iter().map(|t| (t, true)))
            .chain(self.thread_search_extra_threads.iter().map(|t| (t, false)))
        {
            if thr.deleted_at.is_some() || !seen_tids.insert(thr.id.as_str()) {
                continue;
            }
            if (!thr.is_listed() && !thr.is_side_chat())
                || (!self.thread_visible_in_sidebar(&thr.id)
                    && !(self.is_master_thread(&thr.id) && !terms.is_empty()))
            {
                continue;
            }
            if terms.is_empty() && (thr.is_archived() || thr.is_side_chat()) {
                continue;
            }
            let proj_name = self
                .project_for(&thr.project_id)
                .map(|p| p.title.as_str())
                .unwrap_or("No project");
            let server_title_extra = from_palette_extra
                && !self.palette_thread_search_matches.contains_key(&thr.id);
            candidates.push(Candidate {
                thr,
                proj_name,
                server_id: None,
                server_label: None,
                server_title_extra,
            });
        }
        // Without a search these are the latest threads, and they are the open server's.
        if !terms.is_empty() {
            for server in self.other_servers.list() {
                for (thr, from_palette_extra) in server
                    .threads
                    .iter()
                    .map(|t| (t, false))
                    .chain(server.live.palette_thread_search_extra_threads.iter().map(|t| (t, true)))
                    .chain(server.live.thread_search_extra_threads.iter().map(|t| (t, false)))
                {
                    if thr.deleted_at.is_some() || !seen_tids.insert(thr.id.as_str()) {
                        continue;
                    }
                    if !thr.is_listed() && !thr.is_side_chat() {
                        continue;
                    }
                    let proj_name = server.project_title(&thr.project_id);
                    let server_title_extra = from_palette_extra
                        && !server.live.palette_thread_search_matches.contains_key(&thr.id);
                    candidates.push(Candidate {
                        thr,
                        proj_name,
                        server_id: Some(server.id.as_str()),
                        server_label: Some(server.label.as_str()),
                        server_title_extra,
                    });
                }
            }
        }
        candidates.sort_by(|a, b| {
            let a_rank = usize::from(a.thr.is_settled()) + usize::from(a.thr.is_archived()) * 2;
            let b_rank = usize::from(b.thr.is_settled()) + usize::from(b.thr.is_archived()) * 2;
            a_rank
                .cmp(&b_rank)
                .then_with(|| {
                    b.thr
                        .display_activity_timestamp()
                        .cmp(a.thr.display_activity_timestamp())
                })
                .then_with(|| a.server_id.is_some().cmp(&b.server_id.is_some()))
        });

        let end = items.len() + limit;
        for cand in candidates {
            let thr = cand.thr;
            let branch = thr.branch.as_deref().filter(|name| !name.is_empty());
            let status_tag = if thr.is_side_chat() {
                Some("Side chat")
            } else if thr.is_archived() {
                Some("Archived")
            } else if thr.is_settled() {
                Some("Settled")
            } else if thr.is_snoozed() {
                Some("Snoozed")
            } else {
                None
            };
            let on_server = cand.server_label.map(|label| format!("on {label}"));
            let base_subtitle = [status_tag, Some(cand.proj_name), branch, on_server.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let title_lower = thr.title.to_ascii_lowercase();
            let pr_hint = matched_pr_hint(thr, &title_lower, terms);
            if !terms.is_empty() {
                let mut hay = format!(
                    "threads {} {} {} {} {}",
                    title_lower,
                    base_subtitle.to_ascii_lowercase(),
                    thr.group
                        .as_ref()
                        .map(|g| g.name.to_ascii_lowercase())
                        .unwrap_or_default(),
                    thr.id.to_ascii_lowercase(),
                    thr.model_selection.model.to_ascii_lowercase(),
                );
                for pr in thr.active_pull_requests() {
                    hay.push_str(&format!(
                        " #{} {} {} {}",
                        pr.number,
                        pr.number,
                        pr.repository.to_ascii_lowercase(),
                        pr.title
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                    ));
                }
                if !cand.server_title_extra && !terms.iter().all(|term| hay.contains(term)) {
                    continue;
                }
            }
            let subtitle = match pr_hint {
                Some(hint) => format!("{hint} · {base_subtitle}"),
                None => base_subtitle,
            };
            let (id, action) = match cand.server_id {
                Some(server) => (
                    format!("jump-{server}/{}", thr.id),
                    PaletteAction::OpenThreadElsewhere {
                        server: server.to_owned(),
                        thread: thr.id.clone(),
                    },
                ),
                None => (
                    format!("jump-{}", thr.id),
                    PaletteAction::SelectThread(thr.id.clone()),
                ),
            };
            items.push(PaletteItem {
                id,
                group: "Threads",
                title: thr.title.clone(),
                subtitle,
                project_title: Some(cand.proj_name.to_owned()),
                badge: None,
                settled: thr.is_settled() || thr.is_archived(),
                shortcut: None,
                action,
            });
            if terms.is_empty() && items.len() == end {
                break;
            }
        }
    }

    fn append_palette_message_matches(
        &self,
        items: &mut Vec<PaletteItem>,
        query: &str,
        limit: usize,
    ) {
        let mut listed_tids: HashSet<String> = HashSet::new();
        for item in items.iter() {
            match &item.action {
                PaletteAction::SelectThread(id)
                | PaletteAction::OpenThreadElsewhere { thread: id, .. }
                | PaletteAction::SelectThreadAtMessage { thread: id, .. } => {
                    listed_tids.insert(id.clone());
                }
                _ => {}
            }
        }
        struct MsgHit<'a> {
            thr: &'a ThreadShell,
            proj_name: &'a str,
            server_id: Option<&'a str>,
            server_label: Option<&'a str>,
            search_match: &'a ThreadSearchMatch,
        }
        let mut hits: Vec<MsgHit<'_>> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();

        for (tid, m) in &self.palette_thread_search_matches {
            if listed_tids.contains(tid.as_str()) || !seen.insert(tid.as_str()) {
                continue;
            }
            let Some(thr) = self
                .threads
                .iter()
                .chain(self.archived_threads.iter())
                .chain(self.palette_thread_search_extra_threads.iter())
                .chain(self.thread_search_extra_threads.iter())
                .find(|t| t.id == *tid)
            else {
                continue;
            };
            if thr.deleted_at.is_some()
                || thr.is_archived()
                || (!thr.is_listed() && !thr.is_side_chat())
                || (!self.thread_visible_in_sidebar(&thr.id) && !self.is_master_thread(&thr.id))
            {
                continue;
            }
            let proj_name = self
                .project_for(&thr.project_id)
                .map(|p| p.title.as_str())
                .unwrap_or("No project");
            hits.push(MsgHit {
                thr,
                proj_name,
                server_id: None,
                server_label: None,
                search_match: m,
            });
        }

        for server in self.other_servers.list() {
            for (tid, m) in &server.live.palette_thread_search_matches {
                if listed_tids.contains(tid.as_str()) || !seen.insert(tid.as_str()) {
                    continue;
                }
                let Some(thr) = server
                    .threads
                    .iter()
                    .chain(server.live.palette_thread_search_extra_threads.iter())
                    .chain(server.live.thread_search_extra_threads.iter())
                    .find(|t| t.id == *tid)
                else {
                    continue;
                };
                if thr.deleted_at.is_some()
                    || thr.is_archived()
                    || (!thr.is_listed() && !thr.is_side_chat())
                {
                    continue;
                }
                let proj_name = server.project_title(&thr.project_id);
                hits.push(MsgHit {
                    thr,
                    proj_name,
                    server_id: Some(server.id.as_str()),
                    server_label: Some(server.label.as_str()),
                    search_match: m,
                });
            }
        }

        hits.sort_by(|a, b| {
            let aq = a.search_match.quality.unwrap_or(0.0);
            let bq = b.search_match.quality.unwrap_or(0.0);
            bq.partial_cmp(&aq)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let a_ts = a
                        .search_match
                        .message_created_at
                        .as_deref()
                        .unwrap_or_else(|| a.thr.display_activity_timestamp());
                    let b_ts = b
                        .search_match
                        .message_created_at
                        .as_deref()
                        .unwrap_or_else(|| b.thr.display_activity_timestamp());
                    b_ts.cmp(a_ts)
                })
                .then_with(|| a.thr.id.cmp(&b.thr.id))
        });

        for hit in hits.into_iter().take(limit) {
            let thr = hit.thr;
            let m = hit.search_match;
            let on_server = hit.server_label.map(|label| format!("on {label}"));
            let status_tag = if thr.is_side_chat() {
                Some("Side chat")
            } else if thr.is_settled() {
                Some("Settled")
            } else if thr.is_snoozed() {
                Some("Snoozed")
            } else {
                None
            };
            let context = [status_tag, Some(hit.proj_name), on_server.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let snippet = centered_palette_snippet(&m.snippet, query);
            let subtitle = if snippet.is_empty() {
                context
            } else {
                let who = if m.source == "user" { "You: " } else { "Agent: " };
                format!("{who}{snippet} · {context}")
            };
            let msg_id = m
                .message_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
            let (id, action) = match (hit.server_id, msg_id) {
                (server, Some(message_id)) => (
                    match server {
                        Some(srv) => format!("jump-msg-{srv}/{}", thr.id),
                        None => format!("jump-msg-{}", thr.id),
                    },
                    PaletteAction::SelectThreadAtMessage {
                        server: server.map(str::to_owned),
                        thread: thr.id.clone(),
                        message_id,
                    },
                ),
                (Some(srv), None) => (
                    format!("jump-msg-{srv}/{}", thr.id),
                    PaletteAction::OpenThreadElsewhere {
                        server: srv.to_owned(),
                        thread: thr.id.clone(),
                    },
                ),
                (None, None) => (
                    format!("jump-msg-{}", thr.id),
                    PaletteAction::SelectThread(thr.id.clone()),
                ),
            };
            items.push(PaletteItem {
                id,
                group: "In messages",
                title: thr.title.clone(),
                subtitle,
                project_title: Some(hit.proj_name.to_owned()),
                badge: None,
                settled: thr.is_settled() || thr.is_archived(),
                shortcut: None,
                action,
            });
        }
    }

    fn append_palette_prs(&self, items: &mut Vec<PaletteItem>, terms: &[&str], limit: usize) {
        // Indexed GitHub Pull Requests: searchable by `#number`, title, repo, project, branch,
        // `@author`, state (`open`/`merged`/`closed`/`draft`), CI/review status, or `"pr"`.
        let end = items.len() + limit;
        let mut seen_pr_keys: HashSet<(String, u64)> = HashSet::new();
        for item in self.all_live_env_prs() {
            let pr = item.pr;
            let pr_dedup_key = (pr.repository.to_ascii_lowercase(), pr.number);
            if !seen_pr_keys.insert(pr_dedup_key) {
                continue;
            }
            let lane = crate::ui::prs_issues_view::classify_pr_lane_in_env(self, item.env_id, pr);
            if terms.is_empty() && matches!(lane, PrLane::Merged | PrLane::Closed) {
                continue;
            }
            let (_, proj_name, _) = self.resolved_pr_project_in_env(item.env_id, pr);
            let author_str = pr
                .author
                .as_ref()
                .map(|a| format!("@{}", a.login))
                .unwrap_or_default();
            let title = format!("#{} {}", pr.number, pr.title);
            let subtitle = format!(
                "{} · {} · {} → {}{}",
                lane.title(),
                pr.repository,
                pr.head_branch,
                pr.base_branch,
                if author_str.is_empty() {
                    String::new()
                } else {
                    format!(" · {author_str}")
                }
            );
            if !terms.is_empty() {
                let hay = format!(
                    "pull request pr #{} {} {} {} {} {} {} {} {} {} {}",
                    pr.number,
                    pr.number,
                    pr.title.to_ascii_lowercase(),
                    pr.repository.to_ascii_lowercase(),
                    proj_name.to_ascii_lowercase(),
                    pr.head_branch.to_ascii_lowercase(),
                    pr.base_branch.to_ascii_lowercase(),
                    author_str.to_ascii_lowercase(),
                    pr.state.to_ascii_lowercase(),
                    lane.title().to_ascii_lowercase(),
                    pr.review_decision
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase(),
                );
                if !terms.iter().all(|term| hay.contains(term)) {
                    continue;
                }
            }
            let badge = match lane {
                PrLane::FixAndShip | PrLane::ReviewQueue => PaletteBadge::PrAttention,
                PrLane::ReadyToMerge | PrLane::Waiting | PrLane::Draft => PaletteBadge::PrOpen,
                PrLane::Merged => PaletteBadge::PrMerged,
                PrLane::Closed => PaletteBadge::PrClosed,
            };
            items.push(PaletteItem {
                id: format!("jump-pr-{}-{}", pr.repository, pr.number),
                group: "Pull requests",
                title,
                subtitle,
                project_title: Some(proj_name.to_owned()),
                badge: Some(badge),
                settled: false,
                shortcut: None,
                action: PaletteAction::InspectPullRequest(Box::new(pr.clone())),
            });
            if terms.is_empty() && items.len() == end {
                break;
            }
        }
    }

    fn append_palette_issues(&self, items: &mut Vec<PaletteItem>, terms: &[&str], limit: usize) {
        // Indexed GitHub / Linear Issues: searchable by key (`#123`, `LIN-42`), title, repo/scope,
        // project, tracker, labels, state, or `"issue"`.
        let end = items.len() + limit;
        let mut seen_issue_keys: HashSet<(String, String, String, String)> = HashSet::new();
        for item in self.all_live_env_issues() {
            let issue = item.issue;
            let issue_dedup_key = super::issue_detail::issue_identity(issue);
            if !seen_issue_keys.insert(issue_dedup_key) {
                continue;
            }
            let is_closed = issue.state.category.eq_ignore_ascii_case("closed");
            if terms.is_empty() && is_closed {
                continue;
            }
            let proj_name = self
                .project_for_in_env(Some(item.env_id), &issue.project_id)
                .map(|p| p.title.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| (!issue.project_title.is_empty()).then_some(issue.project_title.as_str()))
                .unwrap_or(issue.scope.as_str());
            let title = format!("{} {}", issue.display_key, issue.title);
            let subtitle = format!("{} · {} · {}", issue.state.name, issue.tracker, issue.scope);
            if !terms.is_empty() {
                let labels_text: String = issue
                    .labels
                    .iter()
                    .map(|l| l.name.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(" ");
                let hay = format!(
                    "issue {} {} {} {} {} {} {} {} {}",
                    issue.display_key.to_ascii_lowercase(),
                    issue.key.to_ascii_lowercase(),
                    issue.title.to_ascii_lowercase(),
                    issue.scope.to_ascii_lowercase(),
                    proj_name.to_ascii_lowercase(),
                    issue.tracker.to_ascii_lowercase(),
                    issue.state.name.to_ascii_lowercase(),
                    issue.state.category.to_ascii_lowercase(),
                    labels_text,
                );
                if !terms.iter().all(|term| hay.contains(term)) {
                    continue;
                }
            }
            items.push(PaletteItem {
                id: format!("jump-issue-{}-{}", issue.scope, issue.key),
                group: "Issues",
                title,
                subtitle,
                project_title: Some(proj_name.to_owned()),
                badge: Some(if is_closed {
                    PaletteBadge::IssueClosed
                } else {
                    PaletteBadge::IssueOpen
                }),
                settled: false,
                shortcut: None,
                action: PaletteAction::OpenIssue(Box::new(issue.clone())),
            });
            if terms.is_empty() && items.len() == end {
                break;
            }
        }
    }

    pub fn palette_move(&mut self, delta: isize, tx: &mut Tx) {
        let items = self.palette_items();
        self.palette_selected_idx = step_selection(self.palette_selected_idx, items.len(), delta);
        if let Some(it) = items.get(self.palette_selected_idx) {
            tx.scroll_into_view(&it.id);
        }
    }

    pub fn palette_accept_selected(&mut self) {
        let items = self.palette_items();
        if items.is_empty() {
            return;
        }
        let idx = self.palette_selected_idx.min(items.len() - 1);
        let action = items[idx].action.clone();
        self.run_palette_action(action);
    }

    pub fn run_palette_action(&mut self, action: PaletteAction) {
        let came_from_palette = self.active_modal == ActiveModal::CommandPalette;
        let keep_palette_search = came_from_palette
            && matches!(action, PaletteAction::OpenModal(ActiveModal::NewThread));
        self.palette_query.focused = false;
        self.recaps.report = None;
        self.active_modal = ActiveModal::None;
        self.resume_workspace_focus();
        match action {
            PaletteAction::SelectThread(id) => {
                let is_side = self
                    .all_threads_iter()
                    .chain(self.palette_thread_search_extra_threads.iter())
                    .find(|t| t.id == id)
                    .is_some_and(ThreadShell::is_side_chat);
                if is_side {
                    self.open_side_chat_from_sidebar(&id);
                } else {
                    self.select_thread(id);
                }
            }
            PaletteAction::OpenThreadElsewhere { server, thread } => {
                self.open_thread_elsewhere(&server, &thread);
            }
            PaletteAction::SelectThreadAtMessage {
                server,
                thread,
                message_id,
            } => {
                if let Some(server) = server {
                    self.open_thread_elsewhere(&server, &thread);
                    if !message_id.is_empty()
                        && self.selected_thread.as_deref() == Some(thread.as_str())
                    {
                        self.pending_message_jump = Some(crate::app::MessageJump {
                            thread_id: thread,
                            message_id,
                            pages: 0,
                        });
                    }
                } else {
                    let is_side = self
                        .all_threads_iter()
                        .chain(self.palette_thread_search_extra_threads.iter())
                        .find(|t| t.id == thread)
                        .is_some_and(ThreadShell::is_side_chat);
                    if is_side {
                        self.open_side_chat_from_sidebar(&thread);
                    } else {
                        self.select_thread(thread.clone());
                        if !message_id.is_empty() {
                            self.pending_message_jump = Some(crate::app::MessageJump {
                                thread_id: thread,
                                message_id,
                                pages: 0,
                            });
                        }
                    }
                }
            }
            PaletteAction::OpenFile { path, line } => self.open_picked_file(path, line),
            PaletteAction::InspectPullRequest(pr) => {
                let env_id = self
                    .find_env_pr_by_key(&pr.key())
                    .map(|(eid, _)| eid);
                if let Some(linked) = self
                    .threads_linked_to_pr_in_env(env_id.as_deref(), &pr)
                    .first()
                {
                    let tid = linked.id.clone();
                    if self.is_focused_env(env_id.as_deref()) {
                        self.select_thread(tid);
                    } else if let Some(eid) = env_id.as_deref() {
                        let _ = self.focus_environment(eid, Some(tid));
                    }
                }
                if self.active_tab != WorkspaceTab::Chat {
                    self.switch_tab(WorkspaceTab::Chat);
                }
                self.open_pull_request_entry_in_env(env_id, &pr);
            }
            PaletteAction::OpenIssue(issue) => {
                use crate::ui::prs_issues_view::{
                    issue_matches_query, issue_row_key, search_terms,
                };
                let env_id = self
                    .all_live_env_issues()
                    .into_iter()
                    .find(|i| {
                        super::issue_detail::issue_identity(i.issue)
                            == super::issue_detail::issue_identity(&issue)
                    })
                    .map(|i| i.env_id.to_owned());
                self.set_pr_issues_subtab(1);
                // Only clear filters that hide the destination. This page shares
                // its search field with the PR queue.
                if self
                    .pr_filter_env_id
                    .as_deref()
                    .is_some_and(|filter| env_id.as_deref() != Some(filter))
                {
                    self.pr_filter_env_id = None;
                }
                let env_str = env_id
                    .as_deref()
                    .unwrap_or(self.environment.environment_id.as_str());
                let (project, project_label) = self.resolved_issue_project_in_env(env_str, &issue);
                if !self.matches_pr_project_filter(env_str, &project) {
                    self.clear_pr_filter_projects();
                }
                let project_l = project_label.to_ascii_lowercase();
                if !issue_matches_query(&issue, &project_l, &search_terms(self)) {
                    self.pr_search_query = TextEdit::new("");
                }
                if !issue
                    .state
                    .category
                    .eq_ignore_ascii_case(&self.pr_filter_state)
                {
                    self.pr_filter_state = "all".to_owned();
                }
                self.switch_tab(WorkspaceTab::PullRequests);
                self.pending_restore_prs_scroll = None;
                *self.prs_scroll_restore_guard.borrow_mut() = None;
                let row = issue_row_key(&issue);
                self.pending_focus_key = Some(row.clone());
                self.pending_scroll_to_key = Some((row, 20.0));
                self.open_issue_in_env(env_id, &issue);
            }
            PaletteAction::SwitchTab(WorkspaceTab::Master) => {
                if self.needs_connection() {
                    self.open_modal(ActiveModal::Connect);
                } else {
                    if !self.master_feed.sheet_stack.is_empty() {
                        self.close_all_master_sheets();
                    }
                    self.master_feed.focused_row_key = None;
                    if self.active_tab == WorkspaceTab::Master {
                        self.focus_active_master_composer();
                    } else {
                        self.switch_tab(WorkspaceTab::Master);
                    }
                }
            }
            PaletteAction::SwitchTab(tab) => self.switch_tab(tab),
            PaletteAction::OpenRightPanelDiff => self.open_right_panel_diff(),
            PaletteAction::OpenRightPanelFiles => self.open_right_panel_files(),
            PaletteAction::ToggleBrowser => self.toggle_right_panel_browser(),
            PaletteAction::OpenRightPanelLinkedPrs => self.open_right_panel_linked_prs(),
            PaletteAction::OpenRightPanelDetails => self.open_right_panel_details(),
            PaletteAction::ToggleRightPanel => {
                self.toggle_right_panel();
            }
            PaletteAction::ToggleRightPanelMaximized => self.toggle_right_panel_maximized(),
            PaletteAction::ToggleThreadWorkspaceCard => self.toggle_thread_workspace_card(),
            PaletteAction::OpenModal(m) => {
                self.open_modal(m);
                if m == ActiveModal::NewThread && came_from_palette {
                    self.new_thread_from_palette = true;
                }
            }
            PaletteAction::OpenNewWork => self.enter_master_new_work_mode(),
            PaletteAction::NewThreadNoProject => {
                self.start_new_draft_thread_for_project(None, true)
            }
            PaletteAction::ToggleModelPicker => self.toggle_model_picker(),
            PaletteAction::TogglePlanMode => self.toggle_interaction_mode(),
            PaletteAction::ToggleSettleThread => self.toggle_settle_active_thread(),
            PaletteAction::ToggleUnreadThread => {
                if self.is_master_page_active() {
                    let _ = self.toggle_active_hub_unread();
                } else {
                    self.toggle_active_thread_unread();
                }
            }
            PaletteAction::SnoozeThreadPreset(preset) => {
                if let Some(tid) = self.selected_thread.clone() {
                    self.snooze_thread_preset(&tid, preset);
                }
            }
            PaletteAction::SnoozeThreadCustom => {
                if let Some(id) = self.selected_thread.clone() {
                    self.open_custom_snooze(SnoozeTarget::Thread(id));
                }
            }
            PaletteAction::MoveThread { up: true } => {
                self.move_selected_thread_up();
            }
            PaletteAction::MoveThread { up: false } => {
                self.move_selected_thread_down();
            }
            PaletteAction::MoveThreadToProject { project_id } => {
                if let Some(tid) = self.selected_thread.clone() {
                    self.move_thread_workspace(&tid, project_id);
                }
            }
            PaletteAction::HandoffThread => {
                if let Some(tid) = self.selected_thread.clone() {
                    self.open_thread_handoff_dialog(&tid, None);
                }
            }
            PaletteAction::TogglePinThread => self.toggle_pin_active_thread(),
            PaletteAction::PopOutActiveThread => {
                self.pending_popout_thread = self.selected_thread.clone();
            }
            PaletteAction::RegenerateThreadTitle => self.regenerate_active_thread_title(),
            PaletteAction::CopyActiveReference => {
                self.copy_active_reference(None);
            }
            PaletteAction::CopyPrNumber => {
                self.copy_active_pr_number(None);
            }
            PaletteAction::ForkThread => self.fork_active_thread(),
            PaletteAction::ShareGuestLink => self.ask_guest_share_for_active_thread(),
            PaletteAction::StopActiveThread => self.stop_active_thread(),
            PaletteAction::ToggleArchiveThread => self.toggle_archive_active_thread(),
            PaletteAction::OpenThreadFind => self.open_thread_find(),
            PaletteAction::ReopenClosedPanelTab => {
                self.reopen_last_closed_right_panel_surface();
            }
            PaletteAction::StashDraft => {
                self.stash_current_composer_draft();
            }
            PaletteAction::ToggleVoiceDictation => self.toggle_speech_dictation(),
            PaletteAction::ToggleMasterChatbox => self.toggle_master_chatbox(),
            PaletteAction::StartFreshMasterThread => self.start_fresh_master_thread(),
            PaletteAction::StartGithubSetup => {
                self.start_github_hub_setup();
            }
            PaletteAction::ToggleSidebar => self.toggle_thread_list(),
            PaletteAction::ToggleBoringSidebar => self.toggle_boring_sidebar(),
            PaletteAction::ToggleUsageStatusBar => self.toggle_usage_status_bar(),
            PaletteAction::ToggleTerminal => self.toggle_terminal(),
            PaletteAction::NewTerminal => self.new_terminal(),
            PaletteAction::RunScript(id) => self.run_script(&id),
            PaletteAction::ListServer { id, listed } => self.set_server_listed(&id, listed),
            PaletteAction::ToggleTheme => {
                self.toggle_theme();
            }
            PaletteAction::AskForUiChange => self.write_ui_request(""),
            PaletteAction::ToggleCustomizations => self.toggle_customizations(),
            PaletteAction::SetPanelFullAccess(on) => {
                self.choose_panel_full_access(on);
                if !on {
                    self.set_notice_banner("Panels ask first from now on.");
                }
            }
            PaletteAction::UndoUiChange => self.undo_ui_change(),
            PaletteAction::OpenCustomize => self.open_customize_settings(),
            PaletteAction::OpenPanelPage(id) => self.open_panel_page(&id),
            PaletteAction::StartLocalServer => self.start_local_server(),
            PaletteAction::RefreshShell => self.refresh_shell(),
            PaletteAction::Disconnect => self.disconnect_from_server(),
        }
        if !keep_palette_search {
            self.reset_palette_thread_search_state(true);
        }
    }

    pub fn close_picker(&mut self, tx: &mut Tx) {
        self.palette_query.focused = false;
        self.new_thread_search.focused = false;
        self.add_project.input.focused = false;
        self.pending_focus_key = None;
        self.active_modal = ActiveModal::None;
        self.new_thread_from_palette = false;
        self.reset_palette_thread_search_state(true);
        self.resume_workspace_focus();
        self.apply_pending_layout_effects(tx);
    }

    pub fn back_from_new_thread(&mut self, tx: &mut Tx) {
        if !self.new_thread_from_palette {
            self.close_picker(tx);
            return;
        }
        // Resume the original results and cursor without reloading or clearing the search.
        self.active_modal = ActiveModal::CommandPalette;
        self.new_thread_from_palette = false;
        self.new_thread_search.focused = false;
        self.palette_query.focused = true;
        tx.focus("palette-search-input", false);
        self.palette_move(0, tx);
    }

    /// Shared by the focused input and the window fallback. Other app shortcuts
    /// must not change the workspace behind either picker.
    pub fn picker_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let commands = self.active_modal == ActiveModal::CommandPalette;
        match ev.key {
            Key::Up | Key::Down => {
                let delta = if ev.key == Key::Down { 1 } else { -1 };
                if commands {
                    self.palette_move(delta, tx);
                } else {
                    self.new_thread_move(delta, tx);
                }
            }
            Key::Tab if commands && !ev.mods.alt && !ev.mods.cmd && !ev.mods.ctrl => {
                let scopes = PaletteScope::ALL;
                let current = scopes
                    .iter()
                    .position(|&s| s == self.effective_palette_scope())
                    .unwrap_or(0);
                let next =
                    step_selection(current, scopes.len(), if ev.mods.shift { -1 } else { 1 });
                self.set_palette_scope(scopes[next], tx);
            }
            Key::Enter => {
                if !tx.key_repeat() {
                    if commands {
                        self.palette_accept_selected();
                    } else {
                        self.new_thread_accept_selected();
                    }
                    self.apply_pending_layout_effects(tx);
                }
            }
            Key::Backspace if !commands && self.new_thread_search.text.is_empty() => {
                self.back_from_new_thread(tx);
            }
            Key::Escape => self.close_picker(tx),
            _ if ev.is_command('k') && commands && self.palette_scope == PaletteScope::Files => {
                self.set_palette_scope(PaletteScope::All, tx);
            }
            _ if ev.is_command('k') => self.close_picker(tx),
            _ if commands && ev.is_command('p') && !ev.mods.shift && !ev.mods.alt => {
                self.toggle_file_picker(tx);
            }
            _ if !commands && ev.is_command('n') && ev.mods.alt => {
                self.launch_new_thread_for_project(None);
                self.apply_pending_layout_effects(tx);
            }
            _ if !commands => {
                let Some(digit) = (1..=9).find(|&i| ev.is_command((b'0' + i) as char)) else {
                    return false;
                };
                if let Some(project) = self
                    .new_thread_picker_entries()
                    .into_iter()
                    .flatten()
                    .nth((digit - 1) as usize)
                {
                    self.launch_new_thread_for_project(Some(project.id.clone()));
                    self.apply_pending_layout_effects(tx);
                }
            }
            _ => return false,
        }
        true
    }
}

fn settings_shortcut(ev: &KeyEvent) -> Option<ActiveModal> {
    if ev.is_command(',') || (ev.mods.shift && ev.is_command('<')) {
        Some(if ev.mods.shift { ActiveModal::Connect } else { ActiveModal::Settings })
    } else {
        None
    }
}

/// Keys while a dialog covers the window, or `None` when nothing does.
///
/// The dialog's own fields and buttons have had the key by now, so this only closes it. No
/// workspace shortcut gets past: it would act on a thread the user can't see.
fn blocking_modal_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let escape = ev.key == Key::Escape;
    // Unclaimed, ⌘W would close the window behind the dialog.
    let claimed = ev.is_command('w');
    if s.pending_disconnect_confirm.is_some() {
        if escape || ev.key == Key::Enter {
            s.cancel_disconnect();
        }
        return Some(true);
    }
    if s.panel_access.is_asking() {
        if escape {
            s.refuse_panel();
        }
        return Some(escape || claimed);
    }
    if s.pending_guest_share.is_some() {
        if escape {
            s.cancel_guest_share();
        }
        return Some(escape || claimed);
    }
    if s.thread_handoff_dialog.is_some() {
        if escape {
            s.close_thread_handoff_dialog();
        }
        return Some(escape || claimed);
    }
    if s.pending_delete.is_some() || s.asks_rollback_in_main() {
        if escape {
            s.cancel_delete();
            s.cancel_rollback();
        }
        return Some(escape || claimed);
    }
    if s.pending_commit.is_some() {
        if escape {
            s.cancel_commit();
        } else if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
            if !tx.key_repeat() {
                s.confirm_commit_default();
            }
            return Some(true);
        }
        return Some(escape || claimed);
    }
    if s.review_key().is_some() {
        if escape {
            s.close_pr_review();
        } else if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
            if !tx.key_repeat() {
                s.submit_pr_review();
            }
            return Some(true);
        }
        return Some(escape || claimed);
    }
    if s.closing_pr().is_some() {
        if escape {
            s.cancel_close_pr();
        }
        return Some(escape || claimed);
    }
    match s.active_modal {
        ActiveModal::None if s.annotating_image.is_some() => {
            if escape {
                s.cancel_image_annotation();
            } else if ev.is_command('z') && !ev.mods.shift && !ev.mods.alt {
                if let Some(session) = &mut s.annotating_image {
                    session.undo();
                }
            } else if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                if !tx.key_repeat() {
                    s.save_image_annotation();
                }
            } else {
                return Some(claimed);
            }
            return Some(true);
        }
        ActiveModal::None if s.image_lightbox.is_some() => {
            return Some(lightbox_key(s, ev, tx) || claimed);
        }
        ActiveModal::None => return None,
        ActiveModal::CommandPalette | ActiveModal::NewThread => {
            return Some(s.picker_key(ev, tx) || claimed);
        }
        ActiveModal::PreparingScratch => {
            if escape {
                s.close_modals();
            }
            return Some(true);
        }
        ActiveModal::Settings if ev.is_command('f') && !ev.mods.shift && !ev.mods.alt => {
            tx.focus("settings-search-input", false);
            tx.select_all_text("settings-search-input");
            return Some(true);
        }
        ActiveModal::Settings if escape && !s.settings_search.text.is_empty() => {
            s.clear_settings_search(tx);
            return Some(true);
        }
        ActiveModal::Settings | ActiveModal::Connect if let Some(asked) = settings_shortcut(ev) => {
            if s.active_modal == asked {
                s.close_modals();
                s.apply_pending_layout_effects(tx);
            } else {
                s.open_modal(asked);
            }
            return Some(true);
        }
        ActiveModal::AddProject => {
            if s.add_project_modal_key(ev, tx) {
                return Some(true);
            }
        }
        ActiveModal::ApprovalsInbox if is_approvals_inbox_shortcut(ev) => {
            s.close_modals();
            s.apply_pending_layout_effects(tx);
            return Some(true);
        }
        ActiveModal::LinkEnvironment | ActiveModal::LinkSeveral => {
            if escape {
                s.close_peer_link_dialogs();
                return Some(true);
            }
            return Some(claimed);
        }
        ActiveModal::Settings
        | ActiveModal::Connect
        | ActiveModal::ReviewApproval
        | ActiveModal::ApprovalsInbox
        | ActiveModal::CustomSnooze
        | ActiveModal::NewGroup
        | ActiveModal::Wrapped
        | ActiveModal::Recap(_) => {}
    }
    if escape {
        s.close_modals();
        s.apply_pending_layout_effects(tx);
    }
    Some(escape || claimed)
}

fn lightbox_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('c') && !ev.mods.shift && !ev.mods.alt {
        if let Some(key) = s.image_lightbox.as_ref().map(|lb| lb.cache_key.clone()) {
            s.copy_image_to_clipboard(&key, tx);
        }
        return true;
    }
    match ev.key {
        Key::Escape => {
            s.close_image_lightbox();
            s.apply_pending_layout_effects(tx);
        }
        Key::Left => {
            s.step_image_lightbox(-1);
        }
        Key::Right => {
            s.step_image_lightbox(1);
        }
        Key::Text(ref ch) if ch == "+" || ch == "=" => s.adjust_image_lightbox_zoom(0.25),
        Key::Text(ref ch) if ch == "-" => s.adjust_image_lightbox_zoom(-0.25),
        Key::Text(ref ch) if ch == "0" => s.reset_image_lightbox_zoom(),
        _ => return false,
    }
    true
}

const ESC_STOP_WINDOW: Duration = Duration::from_millis(1500);

#[derive(PartialEq, Eq)]
pub(super) struct StopTarget {
    thread: String,
    run: Option<String>,
    activity_started: Option<String>,
    activity_status: Option<String>,
    status: String,
    subagent: Option<(String, Option<String>, String)>,
}

impl AppState {
    fn visible_right_panel_kind(&self) -> Option<RightPanelSurfaceKind> {
        (self.active_tab == WorkspaceTab::Chat && self.is_right_panel_open())
            .then(|| self.active_right_panel_surface().map(|s| s.kind.clone()))
            .flatten()
    }

    fn visible_panel_find_open(&self) -> bool {
        match self.visible_right_panel_kind() {
            Some(RightPanelSurfaceKind::Files) => self.files_find.open,
            Some(RightPanelSurfaceKind::Diff) => self.diff_find.open,
            _ => false,
        }
    }

    fn esc_stop_target(&self) -> Option<StopTarget> {
        let t = self.active_thread()?;
        if !self.on_threads_page()
            || self.has_blocking_modal()
            || self.is_right_panel_maximized()
            || self.is_terminal_focused()
            || self.search.focused
            || self.file_search_query.focused
            || self.file_editor.focused
            || self.is_typing_diff_note()
            || self.custom.is_typing()
            || self.thread_find_open
            || self.thread_find_query.focused
            || self.visible_panel_find_open()
            || self.side_chat_composers.values().any(|edit| edit.focused)
            || self.runtime_requests.editing_answer(&t.id)
            || self.citation_editor.is_some()
            || self.editing_queued_run.is_some()
            || self.composer.preedit().is_some()
            || !self.composer_is_empty()
            || !self.can("orchestration:operate")
            || !self.is_thread_effectively_busy(&t.id)
        {
            return None;
        }
        Some(StopTarget {
            thread: t.id.clone(),
            run: t
                .active_run_id
                .as_deref()
                .or(t.latest_run_id.as_deref())
                .map(str::to_owned),
            activity_started: t
                .activity_run_started_at
                .as_deref()
                .or(t.latest_run_started_at.as_deref())
                .map(str::to_owned),
            activity_status: t.activity_run_status.as_deref().map(str::to_owned),
            status: t.status.clone(),
            subagent: self
                .subagent_record_for_child(&t.id)
                .map(|sub| (sub.id.clone(), sub.run_id.clone(), sub.status.clone())),
        })
    }

    pub fn can_esc_stop(&self) -> bool {
        self.esc_stop_target().is_some()
    }

    pub fn esc_stop_armed(&self) -> bool {
        self.esc_stop.is_some()
    }

    pub fn disarm_esc_stop(&mut self) {
        self.esc_stop = None;
    }

    pub fn poll_esc_stop(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let Some((target, deadline)) = &self.esc_stop else {
            return false;
        };
        if now >= *deadline || self.esc_stop_target().as_ref() != Some(target) {
            self.disarm_esc_stop();
            return true;
        }
        tx.wake_after(*deadline - now);
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FindSurface {
    Diff,
    FilesContent,
    FilesTree,
    Thread,
    PullRequests,
    Sidebar,
}

fn active_find_surface(s: &AppState, tx: &Tx) -> FindSurface {
    if let Some(surface) = s.visible_right_panel_kind()
        && (s.is_right_panel_maximized() || tx.focus_within("right-panel-root"))
    {
        match surface {
            RightPanelSurfaceKind::Diff => return FindSurface::Diff,
            RightPanelSurfaceKind::Files => {
                let can_find_in_file = s.selected_file.is_some()
                    && s.selected_file_image_key.is_none()
                    && !s.selected_file_loading
                    && s.selected_file_error.is_none();
                let in_file_tree = tx.focus_within("files-tree-pane")
                    || tx.focused() == Some("files-tree-toggle");
                return if can_find_in_file && !in_file_tree {
                    FindSurface::FilesContent
                } else {
                    FindSurface::FilesTree
                };
            }
            _ => {}
        }
    }
    if s.active_tab == WorkspaceTab::Chat && s.selected_thread.is_some() {
        FindSurface::Thread
    } else if s.active_tab == WorkspaceTab::PullRequests {
        FindSurface::PullRequests
    } else {
        FindSurface::Sidebar
    }
}

/// `Esc` in the `+ New work` popup closes the topmost thing that is open in it, and then the popup.
pub fn step_out_of_master_new_work(s: &mut AppState, tx: &mut Tx) {
    if s.is_master_new_work_model_picker_open() {
        s.close_model_picker(tx);
    } else if s.master_feed.new_work.has_open_submenu() {
        s.master_feed.new_work.close_submenus();
        s.request_focus_master_new_work_input();
        s.apply_pending_layout_effects(tx);
        s.master_feed.bump();
    } else if s.master_new_work_menu_items().is_some() {
        s.dismiss_master_new_work_menu();
    } else if s.speech_listening && s.dictating_master_new_work() {
        s.stop_dictation();
    } else {
        s.reset_master_composer_mode();
        s.restore_focus_after_master_new_work(tx);
    }
}

/// The shortcuts of the `+ New work` popup that work wherever the focus is in it.
pub fn master_new_work_shortcut(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.alt {
        return false;
    }
    let first = !tx.key_repeat();
    if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift {
        if first {
            s.submit_master_new_work_popup(true, tx);
        }
        return true;
    }
    if !ev.mods.shift {
        return false;
    }
    if ev.is_command('m') || ev.is_command('e') {
        if first {
            s.toggle_master_new_work_model_picker();
            s.apply_pending_layout_effects(tx);
        }
    } else if ev.is_command('a') {
        if first {
            s.toggle_master_new_work_interaction_mode();
        }
    } else if ev.is_command('g') {
        if first && s.master_new_work_uses_worktree() {
            s.toggle_master_new_work_base_menu(tx);
        }
    } else if ev.is_command('x') {
        if first {
            s.toggle_master_new_work_worktree();
            s.apply_pending_layout_effects(tx);
        }
    } else if ev.is_command('d') {
        let env = s.master_new_work_env_id();
        if cfg!(target_os = "macos") && first && s.can_operate_in_env(&env) {
            s.toggle_master_new_work_speech_dictation();
        }
    } else {
        return false;
    }
    true
}

fn handle_master_new_work_popup_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        step_out_of_master_new_work(s, tx);
        return true;
    }
    if ev.is_command('n') && !ev.mods.alt {
        if !tx.key_repeat() {
            s.request_focus_master_new_work_input();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    // Claim `⌘W` so it never closes the window or panel behind the popup; let other keys
    // (such as `Tab` focus traversal) fall through to Rune without firing workspace shortcuts.
    master_new_work_shortcut(s, ev, tx) || ev.is_command('w')
}

pub fn handle_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.note_user_activity();
    // A dismissal consumes the key and cancels any earlier confirmation.
    if ev.key == Key::Escape && tx.key_repeat() {
        return true;
    }
    let armed = s.esc_stop.take();
    if s.custom_key(ev, true, tx) || s.picking_key(ev) {
        return true;
    }
    if !ev.is_command('q')
        && let Some(handled) = blocking_modal_key(s, ev, tx)
    {
        return handled;
    }

    if (s.model_picker_open || s.side_chat_model_picker_thread.is_some())
        && crate::ui::composer::handle_model_picker_shortcut(
            s,
            s.side_chat_model_picker_thread.clone().as_deref(),
            ev,
            tx,
        )
    {
        return true;
    }

    if s.is_master_new_work_popup_visible()
        && !(ev.is_command('q') && !ev.mods.shift && !ev.mods.alt)
    {
        return handle_master_new_work_popup_key(s, ev, tx);
    }

    if ev.key == Key::Escape {
        if s.draft_hero_env_menu_open {
            s.draft_hero_env_menu_open = false;
            return true;
        }
        if s.sticky_prompt_expanded_turn.take().is_some() {
            return true;
        }
        if s.citation_editor.is_some() {
            s.cancel_citation_editor(tx);
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.selected_assistant_quote.is_some() || tx.text_selection().is_some() {
            s.selected_assistant_quote = None;
            tx.clear_text_selection();
            return true;
        }
        if s.annotating_image.is_some() {
            s.cancel_image_annotation();
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.active_modal == ActiveModal::None {
            let right_panel_kind = s.visible_right_panel_kind();
            if s.files_find.open
                && right_panel_kind == Some(RightPanelSurfaceKind::Files)
                && (s.files_find.query.focused
                    || tx.focus_within("files-find-bar")
                    || tx.focus_within("files-viewer-pane")
                    || tx.focused().is_none())
            {
                s.close_files_find();
                s.apply_pending_layout_effects(tx);
                return true;
            }
            if s.diff_find.open
                && right_panel_kind == Some(RightPanelSurfaceKind::Diff)
                && (s.diff_find.query.focused
                    || tx.focus_within("diff-find-bar")
                    || tx.focus_within("right-panel-root")
                    || tx.focused().is_none())
            {
                s.close_diff_find();
                s.apply_pending_layout_effects(tx);
                return true;
            }
            if s.thread_find_open {
                s.close_thread_find();
                s.apply_pending_layout_effects(tx);
                return true;
            }
        }
        if s.search.focused || s.search_history_open {
            return s.sidebar_search_key(&ev.key, tx);
        }
        if s.model_picker_open
            || s.pr_hover.active.is_some()
            || s.pr_link_hover.active.is_some()
            || s.side_chat_model_picker_thread.is_some()
            || s.composer_stash_menu_open
            || s.project_scope_menu_open
            || s.pr_project_menu_open
            || s.pr_sort_menu_open
            || s.pr_confirm_merge.is_some()
            || s.confirm_end_terminal.is_some()
            || s.has_pr_merge_menu_state()
            || s.pr_reply_thread().is_some()
            || s.pr_reviews.is_writing()
            || s.right_panel_add_menu_open
            || s.sidebar_group_menu.is_some()
            || s.sidebar_thread_menu.is_some()
            || s.sidebar_snooze_menu_thread.is_some()
            || s.master_feed.snooze_menu_target.is_some()
            || s.master_feed.context_menu_target.is_some()
            || s.draft_hero_project_menu_open
            || s.draft_hero_base.open
            || s.new_task.menu_open()
            || s.master.mention_open
            || s.master.switch_menu_open
            || s.thread_card_menu.is_some()
            || s.renaming_thread.is_some()
            || s.renaming_group.is_some()
        {
            let master_popover_was_open = s.master.mention_open
                || s.master.switch_menu_open
                || s.is_master_model_picker_open();
            let pr_model_picker_was_open = s.is_pr_composer_model_picker_open();
            let was_composer_popover = s.model_picker_open || s.composer_stash_menu_open;
            let keep_unfocused_sheet_triage = s.is_master_page_active()
                && !s.master_feed.sheet_stack.is_empty()
                && !s.composer.focused
                && !was_composer_popover;
            s.side_chat_model_picker_thread = None;
            s.close_modals();
            if pr_model_picker_was_open && s.is_active_pr_on_screen() {
                if let Some(view) = s.active_pr_view.as_mut() {
                    view.message_input.focused = true;
                }
                s.pending_focus_key = Some(super::PR_COMPOSER_INPUT_KEY.to_owned());
            } else if master_popover_was_open && s.is_master_surface_visible() {
                s.master.input.focused = true;
                s.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
            } else if !keep_unfocused_sheet_triage
                && tx.focused().is_none()
                && s.pending_focus_key.is_none()
                && s.is_chat_composer_on_screen()
            {
                s.request_focus_composer();
            }
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.toasts.tray_open {
            s.close_notifications_tray();
            return true;
        }
        if s.host_pressure_popover_open {
            s.close_host_pressure_popover();
            return true;
        }
        if s.usage_bar.popover_open {
            s.close_usage_bar_popover();
            return true;
        }
        if s.shows_hub_status_ribbon() && s.master_feed.working_popover_open {
            s.master_feed.working_popover_open = false;
            s.master_feed.bump();
            return true;
        }
        if s.is_master_page_active() {
            if s.master_feed.pr_picker.is_some() {
                s.master_feed.close_pr_picker();
                return true;
            }
            if s.active_modal == ActiveModal::None && !s.master_feed.sheet_stack.is_empty() {
                if s.master.input.focused {
                    if s.detect_master_trigger().is_some() {
                        s.dismiss_master_menu();
                        return true;
                    }
                    if s.speech_listening && s.dictating_master() {
                        s.stop_dictation();
                        return true;
                    }
                    s.master.input.focused = false;
                    if s.pending_focus_key.as_deref() == Some(super::MASTER_INPUT_KEY) {
                        s.pending_focus_key = None;
                    }
                    tx.blur();
                    return true;
                }
                // Never blur or pop while IME composition is active in the sheet's composer.
                if (s.is_master_focused_thread_chat_sheet_open()
                    && s.composer.preedit().is_some())
                    || s.master_feed
                        .sheet_stack
                        .last()
                        .is_some_and(|l| l.reply_input.preedit().is_some())
                {
                    return true;
                }
                if s.is_master_focused_thread_chat_sheet_open()
                    && s.detect_composer_trigger().is_some()
                {
                    s.dismiss_composer_menu();
                    return true;
                }
                if s.thread_card_popover && !s.thread_card_fits.get() {
                    s.close_thread_card_popover();
                    return true;
                }
                if s.speech_listening && !s.dictating_master() {
                    s.stop_dictation();
                    return true;
                }
                if s.is_secret_input_focused() {
                    s.blur_secret_inputs();
                    tx.blur();
                    return true;
                }
                // Stage 1: when the sheet's composer input is focused, blur it while staying inside
                // the Slide-Over Sheet and keeping the Hub row highlighted so `j`/`k`/`e`/`s`/`r`
                // keyboard triage works immediately.
                if s.is_master_sheet_input_focused() {
                    if let Some((env, tid)) = s.master_top_sheet_thread() {
                        s.master_feed.focused_row_key = Some((
                            super::master_feed::norm_env_id(env),
                            tid.to_owned(),
                        ));
                        s.master_feed.bump();
                    }
                    s.blur_master_composers_in_window(tx);
                    return true;
                }
                // Stage 2: sheet input is not focused (or the sheet has no text input) — pop the
                // top Slide-Over Sheet. Keep the Hub row highlighted and composers unfocused so
                // keyboard navigation (`j`/`k`/`Esc`) continues smoothly without losing focus.
                let popped_kind = s.master_feed.sheet_stack.last().map(|l| l.kind.clone());
                if s.pop_master_sheet_unfocused() {
                    if s.master_feed.sheet_stack.is_empty() {
                        if let Some(super::MasterSheetKind::Thread {
                            env_id, thread_id, ..
                        }) = popped_kind
                        {
                            s.master_feed.focused_row_key = Some((
                                super::master_feed::norm_env_id(&env_id),
                                thread_id,
                            ));
                            s.master_feed.bump();
                        }
                        if s.master_feed.focused_row_key.is_some() {
                            s.blur_master_composers_in_window(tx);
                        } else {
                            s.focus_active_master_composer_in_window(tx);
                        }
                    } else {
                        if let Some((env, tid)) = s.master_top_sheet_thread() {
                            s.master_feed.focused_row_key = Some((
                                super::master_feed::norm_env_id(env),
                                tid.to_owned(),
                            ));
                            s.master_feed.bump();
                        } else if let Some(super::MasterSheetKind::CustomEvent { event_id }) =
                            s.master_feed.sheet_stack.last().map(|l| &l.kind)
                        {
                            s.master_feed.focused_row_key = Some((
                                super::CUSTOM_EVENT_ROW_ENV.to_owned(),
                                event_id.clone(),
                            ));
                            s.master_feed.bump();
                        }
                        s.blur_master_composers_in_window(tx);
                    }
                    return true;
                }
            }
            if s.detect_master_trigger().is_some() {
                s.dismiss_master_menu();
                return true;
            }
            if s.speech_listening && s.dictating_master() {
                s.stop_dictation();
                return true;
            }
            if !matches!(s.master_feed.composer_mode, super::MasterComposerMode::Master) {
                s.reset_master_composer_mode();
                return true;
            }
            if s.esc_stop_target().is_none() {
                if s.master.input.focused && s.master.input.text.is_empty() {
                    s.master.input.focused = false;
                    tx.blur();
                    return true;
                }
                if s.master_feed.focused_row_key.take().is_some() {
                    s.master_feed.bump();
                    return true;
                }
            }
        }
        if s.is_master_chatbox_visible() {
            if s.detect_master_trigger().is_some() {
                s.dismiss_master_menu();
                return true;
            }
            if s.speech_listening && s.dictating_master() {
                s.stop_dictation();
                return true;
            }
            s.close_master_chatbox();
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.detect_composer_trigger().is_some() {
            s.dismiss_composer_menu();
            return true;
        }
        if s.speech_listening {
            s.stop_dictation();
            return true;
        }
        if s.thread_card_popover && !s.thread_card_fits.get() {
            s.close_thread_card_popover();
            return true;
        }
        if s.right_panel_floats.get() && s.is_right_panel_open() {
            s.close_right_panel();
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.is_secret_input_focused() {
            s.blur_secret_inputs();
            tx.blur();
            return true;
        }
        if let Some(target) = s.esc_stop_target() {
            let now = Instant::now();
            if armed.is_some_and(|(previous, deadline)| previous == target && now < deadline) {
                s.stop_active_thread();
            } else {
                s.esc_stop = Some((target, now + ESC_STOP_WINDOW));
                tx.wake_after(ESC_STOP_WINDOW);
            }
            return true;
        }
    }
    if ev.is_command('b') && ev.mods.alt && !ev.mods.shift {
        s.toggle_right_panel();
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('e') && ev.mods.alt && !ev.mods.shift && s.on_threads_page() {
        s.toggle_right_panel_maximized();
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if s.custom_key(ev, false, tx) || s.handle_thread_list_key(ev) {
        return true;
    }
    if is_approvals_inbox_shortcut(ev) {
        s.open_modal(ActiveModal::ApprovalsInbox);
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('b') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.toggle_thread_workspace_card();
        return true;
    }
    if ev.is_command('d') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if cfg!(target_os = "macos") && !tx.key_repeat() {
            if s.is_active_pr_on_screen()
                && (s
                    .active_pr_view
                    .as_ref()
                    .is_some_and(|v| v.message_input.focused)
                    || (!s.is_chat_composer_on_screen() && !s.is_master_surface_visible()))
            {
                let env = s.active_pr_view.as_ref().and_then(|v| v.environment_id.as_deref());
                if s.env_can(env, "orchestration:operate") {
                    s.toggle_pr_composer_speech_dictation();
                }
            } else if (s.is_chat_composer_on_screen() || s.is_master_surface_visible())
                && s.can("orchestration:operate")
            {
                s.toggle_speech_dictation();
            }
        }
        return true;
    }
    if ev.is_command('d') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.toggle_right_panel_diff();
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('j') && ev.mods.shift && !ev.mods.alt {
        if !tx.key_repeat() {
            s.toggle_right_panel_browser();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    // On macOS `webview::watch_quit_key` takes ⌘Q before it gets here.
    if ev.is_command('q') && !ev.mods.shift && !ev.mods.alt {
        let mode = s.quit_mode();
        if mode == crate::storage::QuitConfirmationMode::Direct {
            tx.quit();
            return true;
        }
        let now = Instant::now();
        let confirmed = if tx.key_repeat() {
            mode == crate::storage::QuitConfirmationMode::Hold && s.quit_hold.request_repeat(now)
        } else {
            s.quit_hold.request(now)
        };
        if confirmed {
            tx.quit();
        }
        return true;
    }
    if ev.is_command('t') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() && s.on_threads_page() {
        if s.reopen_last_closed_right_panel_surface() {
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if s.is_terminal_focused() {
        if ev.is_command('w') && !ev.mods.shift && !ev.mods.alt {
            if !tx.key_repeat() {
                s.ask_close_active_terminal();
                s.apply_pending_layout_effects(tx);
            }
            return true;
        }
        if ev.is_command('n') && !ev.mods.shift && !ev.mods.alt {
            if !tx.key_repeat() {
                s.new_terminal();
                s.apply_pending_layout_effects(tx);
            }
            return true;
        }
        let mac_cycle = cfg!(target_os = "macos") && !ev.mods.alt;
        let non_mac_cycle = !cfg!(target_os = "macos")
            && ev.mods.ctrl
            && ev.mods.alt
            && !ev.mods.shift
            && !ev.mods.logo;
        let before = (mac_cycle && ((ev.is_command('[') && ev.mods.shift) || ev.is_command('{')))
            || (non_mac_cycle
                && (matches!(&ev.key, Key::Command('['))
                    || matches!(&ev.key, Key::Text(t) if t == "[")));
        let after = (mac_cycle && ((ev.is_command(']') && ev.mods.shift) || ev.is_command('}')))
            || (non_mac_cycle
                && (matches!(&ev.key, Key::Command(']'))
                    || matches!(&ev.key, Key::Text(t) if t == "]")));
        if before || after {
            s.cycle_terminal(after);
            s.apply_pending_layout_effects(tx);
            return true;
        }
    }
    if ev.is_command('t')
        && !ev.mods.shift
        && !ev.mods.alt
        && !s.is_terminal_focused()
        && s.on_threads_page()
        && s.is_right_panel_open()
    {
        if !tx.key_repeat() && !s.right_panel_add_menu_open {
            crate::ui::native_menus::open_right_panel_add_menu(s, tx);
        }
        return true;
    }
    if ev.is_command('w')
        && !ev.mods.shift
        && !ev.mods.alt
        && s.on_threads_page()
        && s.is_right_panel_open()
    {
        if let Some(active_id) = s.active_right_panel_surface().map(|surf| surf.id.clone()) {
            s.right_panel_close_surface(&active_id);
        } else {
            s.close_right_panel();
        }
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('k') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            s.copy_active_pr_number(Some(tx));
        }
        return true;
    }
    if ev.is_command('k') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.open_modal(ActiveModal::CommandPalette);
        return true;
    }
    if ev.is_command('c') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            s.copy_active_reference(Some(tx));
        }
        return true;
    }
    if ev.is_command('.') && !ev.mods.shift && !ev.mods.alt && !ev.mods.ctrl && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            s.toggle_master_chatbox();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ev.is_command('n') && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            s.enter_master_new_work_mode();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ev.is_command('p') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.on_threads_page() {
            s.toggle_pin_active_thread();
        }
        return true;
    }
    if ev.is_command('p') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.toggle_file_picker(tx);
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('u') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            if s.is_master_page_active() {
                let _ = s.toggle_active_hub_unread();
            } else if s.on_threads_page() {
                s.toggle_active_thread_unread_with_focus(tx.focus_within("right-panel-root"));
            }
        }
        return true;
    }
    if ev.is_command('u') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        let next = if s.active_tab == WorkspaceTab::Usage {
            WorkspaceTab::Chat
        } else {
            WorkspaceTab::Usage
        };
        s.switch_tab(next);
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('f') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.focus_thread_search(tx);
        return true;
    }
    if ev.is_command('f') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        match active_find_surface(s, tx) {
            FindSurface::Diff => {
                s.open_diff_find();
                s.apply_pending_layout_effects(tx);
            }
            FindSurface::FilesContent => {
                s.open_files_find();
                s.apply_pending_layout_effects(tx);
            }
            FindSurface::FilesTree => {
                if !s.files_tree_shown() {
                    s.files_tree_open = Some(true);
                }
                tx.focus("files-search-input", false);
                tx.select_all_text("files-search-input");
            }
            FindSurface::Thread => {
                // A new thread has nothing to find yet.
                if s.is_active_thread_draft_hero() {
                    return true;
                }
                s.open_thread_find();
                s.apply_pending_layout_effects(tx);
                tx.focus("thread-find-input", false);
            }
            FindSurface::PullRequests => {
                let mut closing_detail = false;
                if s.pr_page_single_pane.get() {
                    if s.pr_issues_subtab == 1 && s.issue_view.is_some() {
                        s.close_issue();
                        closing_detail = true;
                    } else if s.pr_issues_subtab == 0 && s.pr_page_detail_open {
                        s.close_page_pr();
                        closing_detail = true;
                    }
                }
                s.pending_focus_key = Some("pr-search-input".to_owned());
                if !closing_detail {
                    s.apply_pending_layout_effects(tx);
                    tx.focus("pr-search-input", false);
                }
            }
            FindSurface::Sidebar => {
                s.focus_thread_search(tx);
            }
        }
        return true;
    }
    if ev.is_command('g') && !ev.mods.alt && !s.is_terminal_focused() {
        let delta = if ev.mods.shift { -1 } else { 1 };
        let surface = active_find_surface(s, tx);
        let in_chat_focus =
            tx.focus_within("composer-shell") || tx.focus_within("timeline-content");
        if s.files_find.open
            && s.visible_right_panel_kind() == Some(RightPanelSurfaceKind::Files)
            && (surface == FindSurface::FilesContent
                || (tx.focused().is_none() && !s.thread_find_open && !in_chat_focus))
        {
            s.step_files_find(delta, tx);
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.diff_find.open
            && s.visible_right_panel_kind() == Some(RightPanelSurfaceKind::Diff)
            && (surface == FindSurface::Diff
                || (tx.focused().is_none() && !s.thread_find_open && !in_chat_focus))
        {
            s.step_diff_find(delta, tx);
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if s.thread_find_open {
            s.thread_find_step(delta);
            s.apply_pending_layout_effects(tx);
            return true;
        }
        if ev.mods.shift && !tx.key_repeat() {
            if s.is_active_thread_draft_hero() {
                if s.active_thread()
                    .is_some_and(|t| s.draft_thread_uses_worktree(&t.id))
                {
                    s.toggle_draft_base_menu(tx);
                    return true;
                }
            } else if s.is_chat_composer_on_screen()
                && s.active_thread().is_some()
                && (s.thread_workspace_card_open || s.thread_card_popover)
            {
                crate::ui::native_menus::open_workspace_card_menu(s, ThreadCardMenu::Branch, tx);
                return true;
            }
        }
    }
    if ev.is_command('m') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.is_chat_composer_on_screen() {
            s.toggle_model_picker();
        } else if s.is_active_pr_on_screen() {
            s.toggle_pr_composer_model_picker();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ev.is_command('e') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            if s.is_chat_composer_on_screen() {
                s.toggle_model_picker();
            } else if s.is_active_pr_on_screen() {
                s.toggle_pr_composer_model_picker();
                s.apply_pending_layout_effects(tx);
            }
        }
        return true;
    }
    if ev.is_command('h') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.is_chat_composer_on_screen() && !tx.key_repeat() {
            s.open_modal(ActiveModal::Connect);
        }
        return true;
    }
    if ev.is_command('x') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.is_active_thread_draft_hero() && !tx.key_repeat() {
            s.toggle_draft_thread_worktree();
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ev.is_command('a') && ev.mods.alt && !ev.mods.shift && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            s.open_customize_settings();
        }
        return true;
    }
    if ev.is_command('a') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.is_chat_composer_on_screen() {
            s.toggle_interaction_mode();
        } else if s.is_active_pr_on_screen() {
            s.toggle_pr_composer_interaction_mode();
        }
        return true;
    }
    if ev.is_command('s') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            if s.is_master_page_active() {
                let _ = s.settle_active_hub_item(tx);
            } else if s.on_threads_page() {
                let prev_selected = s.selected_thread.clone();
                let settling = s.active_thread().is_some_and(|t| !t.is_settled());
                s.toggle_settle_active_thread();
                s.finish_park_action_in_window(prev_selected, settling, tx);
            }
        }
        return true;
    }
    if ev.is_command('l') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if !tx.key_repeat() {
            if s.is_master_page_active() {
                let _ = s.open_active_hub_snooze_menu(tx);
            } else if s.on_threads_page()
                && let Some(thr) = s.active_thread()
                && !thr.is_snoozed()
                && s.can_snooze_thread(thr)
            {
                let tid = thr.id.clone();
                let anchor = if s.thread_workspace_card_open || s.thread_card_popover {
                    "card-actions-toggle".to_owned()
                } else {
                    "thread-card-toggle".to_owned()
                };
                crate::ui::native_menus::open_thread_snooze_menu(s, tid, anchor, tx);
            }
        }
        return true;
    }
    if ev.is_command('o') && ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.open_modal(ActiveModal::NewThread);
        return true;
    }
    if ev.is_command('o') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.open_in_editor(None);
        return true;
    }
    if ev.key == Key::Tab && ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt {
        let delta = if ev.mods.shift { -1 } else { 1 };
        if s.select_adjacent_thread(delta) {
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ((ev.is_command('[') && ev.mods.shift) || ev.is_command('{'))
        && !ev.mods.alt
        && !s.is_terminal_focused()
    {
        if s.select_adjacent_thread(-1) {
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ((ev.is_command(']') && ev.mods.shift) || ev.is_command('}'))
        && !ev.mods.alt
        && !s.is_terminal_focused()
    {
        if s.select_adjacent_thread(1) {
            s.apply_pending_layout_effects(tx);
        }
        return true;
    }
    if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.navigate_back_in_window(tx);
        return true;
    }
    if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        s.navigate_forward_in_window(tx);
        return true;
    }
    if ev.key == Key::Enter
        && !ev.mods.alt
        && !s.is_terminal_focused()
        && s.is_chat_composer_on_screen()
        && ((ev.mods.cmd && ev.mods.shift)
            || (ev.mods.ctrl
                && !ev.mods.cmd
                && !ev.mods.shift
                && (cfg!(target_os = "macos") || !s.composer.focused || s.composer_is_empty())))
        && !s.active_queued_runs().is_empty()
    {
        if !tx.key_repeat() && s.steer_first_queued_run() {
            s.request_timeline_scroll_to_bottom(tx);
        }
        return true;
    }
    if ev.mods.ctrl && ev.mods.shift && !ev.mods.cmd && !s.is_terminal_focused() {
        let delta = match &ev.key {
            Key::Command(',' | '<') => Some(-1),
            Key::Command('.' | '>') => Some(1),
            Key::Text(ch) if matches!(ch.as_str(), "," | "<") => Some(-1),
            Key::Text(ch) if matches!(ch.as_str(), "." | ">") => Some(1),
            _ => None,
        };
        if let Some(delta) = delta {
            s.step_active_reasoning_effort(delta);
            return true;
        }
    }
    if s.active_tab == WorkspaceTab::Usage && !s.search.focused && !s.composer.focused {
        let period = if ev.mods.shift && !ev.mods.alt {
            if ev.is_command('1') || ev.is_command('!') {
                Some(UsageWindow::Past24h)
            } else if ev.is_command('2') || ev.is_command('@') {
                Some(UsageWindow::Days7)
            } else if !cfg!(target_os = "macos") && (ev.is_command('3') || ev.is_command('#')) {
                Some(UsageWindow::Days30)
            } else if !cfg!(target_os = "macos") && (ev.is_command('4') || ev.is_command('$')) {
                Some(UsageWindow::Days90)
            } else {
                None
            }
        } else if cfg!(target_os = "macos") && ev.mods.alt && !ev.mods.shift {
            if ev.is_command('3') {
                Some(UsageWindow::Days30)
            } else if ev.is_command('4') {
                Some(UsageWindow::Days90)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(window) = period {
            s.set_usage_window(window);
            return true;
        }
        if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt
            && let Key::Text(ref ch) = ev.key
            && let Some(metric) = match ch.as_str() {
                "c" | "C" => Some(UsageMetric::Cost),
                "t" | "T" => Some(UsageMetric::Tokens),
                "a" | "A" => Some(UsageMetric::Activity),
                "l" | "L" => Some(UsageMetric::Limits),
                _ => None,
            }
        {
            s.set_usage_metric(metric);
            return true;
        }
    }
    if ev.is_command('n') && ev.mods.alt && !ev.mods.shift && !s.is_terminal_focused() {
        s.start_new_draft_thread_for_project(None, true);
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('j') && !ev.mods.shift && !ev.mods.alt && s.on_threads_page() {
        s.toggle_terminal();
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if let Some(modal) = settings_shortcut(ev) {
        s.open_modal(modal);
        return true;
    }
    if !ev.mods.alt
        && !ev.mods.shift
        && let Some(digit) = ['1', '2', '3', '4', '5', '6']
            .into_iter()
            .find(|&ch| ev.is_command(ch))
    {
        match digit {
            '1' => {
                if !tx.key_repeat() {
                    s.open_master_home(tx);
                }
                return true;
            }
            '2' => s.switch_tab(WorkspaceTab::PullRequests),
            '3' => s.switch_tab(WorkspaceTab::Automations),
            '4' => s.switch_tab(WorkspaceTab::Usage),
            '5' => s.open_right_panel_diff(),
            '6' => s.open_right_panel_files(),
            _ => unreachable!(),
        }
        s.apply_pending_layout_effects(tx);
        return true;
    }
    if ev.is_command('s') && !ev.mods.shift && !ev.mods.alt && !s.is_terminal_focused() {
        if s.is_files_visible()
            && s.file_editing
            && (s.file_editor.focused || (s.file_dirty && !s.composer.focused))
        {
            if s.file_dirty {
                s.save_editing_file();
            }
            return true;
        }
        let in_other_editable = s.search.focused
            || s.file_search_query.focused
            || s.file_editor.focused
            || s.thread_find_query.focused
            || s.files_find.query.focused
            || s.diff_find.query.focused
            || s.is_typing_diff_note()
            || s.custom.is_typing()
            || s.active_pr_view.as_ref().is_some_and(|v| v.message_input.focused)
            || (s.is_master_surface_visible() && s.master.input.focused)
            || s.side_chat_composers.values().any(|e| e.focused)
            || s.citation_editor.is_some()
            || s.editing_queued_run.is_some();
        if s.active_tab == WorkspaceTab::Chat
            && s.can("orchestration:operate")
            && !in_other_editable
        {
            if !tx.key_repeat()
                && !s.stash_current_composer_draft()
                && !s.composer_stashes.is_empty()
            {
                s.toggle_composer_stash_menu();
            }
            return true;
        }
    }
    if s.panel_letters_active()
        && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt)
        && let Key::Text(ref ch) = ev.key
        && let Some(option) =
            PanelOption::ALL.into_iter().find(|o| o.letter().eq_ignore_ascii_case(ch))
        && s.can_open_panel_option(option)
    {
        s.open_panel_option(option);
        s.apply_pending_layout_effects(tx);
        return true;
    }
    // The PR editor can be mounted on the page, in the drawer, or in a Hub sheet.
    if tx.focus_within("pr-thread-input") {
        return false;
    }
    if !tx.text_focused() && s.handle_sidebar_group_undo_key(ev, tx) {
        return true;
    }
    if s.active_tab == WorkspaceTab::PullRequests
        && s.pr_issues_subtab == 1
        && !s.is_any_text_input_focused()
        && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt)
        && let Key::Text(ref ch) = ev.key
        && matches!(ch.as_str(), "j" | "k")
    {
        if let Some(row) = s.step_open_issue(if ch == "j" { 1 } else { -1 }) {
            tx.scroll_into_view(row);
        }
        return true;
    }
    if s.active_tab == WorkspaceTab::PullRequests
        && s.pr_issues_subtab == 0
        && !s.is_any_text_input_focused()
        && !ev.mods.alt
    {
        let cmd = ev.mods.cmd || ev.mods.ctrl;
        match ev.key {
            Key::Text(ref ch)
                if !cmd
                    && !s.pr_project_menu_open
                    && !s.pr_sort_menu_open
                    && matches!(ch.as_str(), "j" | "k") =>
            {
                if let Some(row) = s.step_page_pr(if ch == "j" { 1 } else { -1 }) {
                    tx.scroll_into_view(row);
                }
                return true;
            }
            Key::Down | Key::Up
                if !cmd
                    && !ev.mods.shift
                    && !s.pr_project_menu_open
                    && !s.pr_sort_menu_open =>
            {
                let delta = if ev.key == Key::Down { 1 } else { -1 };
                if let Some(row) = s.step_page_pr(delta) {
                    tx.scroll_into_view(row);
                }
                return true;
            }
            Key::Text(ref ch) if !cmd && ch.eq_ignore_ascii_case("o") => {
                if !tx.key_repeat() {
                    return crate::ui::pr_page::open_active_pr_thread(s, tx);
                }
                return true;
            }
            Key::Enter
                if !cmd && !ev.mods.shift
                    && !s.pr_project_menu_open
                    && !s.pr_sort_menu_open
                    && s.pr_reply_thread().is_none()
                    && !s.pr_reviews.is_writing()
                    && s.pr_confirm_merge.is_none()
                    && !s.is_pr_merge_menu_open() =>
            {
                if tx.key_repeat() {
                    return true;
                }
                return crate::ui::pr_page::open_page_pr(s, tx);
            }
            _ => {}
        }
    }
    // Master Control Center bare-key triage (`j`/`k`/`Down`/`Up` focus/step, `r` reply, `u` unread, `z` undo clear read, `Enter` open).
    if s.handle_master_triage_key(ev, tx) {
        return true;
    }
    // Pending composer question digit shortcuts (`1`-`9` when unfocused, `⌥1`-`⌥9` anywhere).
    if !s.is_any_text_input_focused() && s.handle_pending_question_shortcut(ev, tx, false) {
        return true;
    }
    // Type-anywhere to focus composer when viewing a thread with no modal/input/terminal focused.
    if s.active_tab == WorkspaceTab::Chat
        && s.is_chat_composer_on_screen()
        && s.can("orchestration:operate")
        && !s.is_any_text_input_focused()
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && let Key::Text(ref ch) = ev.key
        && !ch.is_empty()
        && !ch.chars().all(char::is_control)
    {
        if !crate::composer_md::handle_markdown_key(&mut s.composer, ev) {
            s.composer.insert(ch);
        }
        s.after_composer_text_edit(tx);
        s.composer.focused = true;
        tx.focus("composer-input", false);
        return true;
    }
    false
}
