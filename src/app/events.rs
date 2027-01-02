#![forbid(unsafe_code)]

use super::*;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use rune::TextEdit;
use rune_kit::diff::{DiffState, parse as parse_diff};

use crate::client::{
    ClientCommand, ClientEvent, ComposerKind, MessageDraft,
};
use crate::protocol::{
    AuthSessionState, DiffScope, MergeOutcome, PullRequestCheck, ScriptSettings,
    ThreadPullRequestSnapshot, ThreadShell, TimelineItem, html_render_file_name, now_iso8601_utc,
    pick_initial_thread,
};
use crate::storage::{SavedEnvironment, clear_warm_cache};
use crate::t3_connect::ClerkAuthStep;
use crate::webview::InlineHtmlView;

pub(super) fn coalesce_client_events(events: Vec<ClientEvent>) -> Vec<ClientEvent> {
    if events.len() <= 1 {
        return events;
    }
    let mut out: Vec<ClientEvent> = Vec::with_capacity(events.len());
    for ev in events {
        if let ClientEvent::ThreadTextDelta {
            ref thread_id,
            ref target,
            ref id,
            ref mirror_item_id,
            ref chunk,
            done,
        } = ev
            && let Some(ClientEvent::ThreadTextDelta {
                thread_id: prev_tid,
                target: prev_target,
                id: prev_id,
                mirror_item_id: prev_mirror,
                chunk: prev_chunk,
                done: prev_done,
            }) = out.last_mut()
            && !*prev_done
            && prev_tid == thread_id
            && prev_target == target
            && prev_id == id
            && prev_mirror == mirror_item_id
        {
            prev_chunk.push_str(chunk);
            *prev_done = done;
            continue;
        }
        if let ClientEvent::TerminalOutput {
            ref thread_id,
            ref terminal_id,
            ref data,
        } = ev
            && let Some(ClientEvent::TerminalOutput {
                thread_id: prev_tid,
                terminal_id: prev_term_id,
                data: prev_data,
            }) = out.last_mut()
            && prev_tid == thread_id
            && prev_term_id == terminal_id
        {
            prev_data.push_str(data);
            continue;
        }
        out.push(ev);
    }
    out
}

fn diff_view_is_empty(s: &AppState) -> bool {
    s.diff_state.files().is_empty()
}

fn merge_queue_added_notice(pr_number: u64, position: usize) -> String {
    if position > 0 {
        format!("Added PR #{pr_number} to merge queue (#{position})")
    } else {
        format!("Added PR #{pr_number} to merge queue")
    }
}

/// Whether an event still counts when it may come from a connection the user cancelled.
///
/// Everything a server says about itself goes with the connection. What this computer, T3
/// Connect or the worker itself reports doesn't, and neither does work being handed back.
fn outlives_cancelled_connect(ev: &ClientEvent) -> bool {
    matches!(
        ev,
        ClientEvent::ConnectCancelled
            | ClientEvent::LocalServerState { .. }
            | ClientEvent::ManagedLocalServerStarted { .. }
            | ClientEvent::LocalServersDiscovered(_)
            | ClientEvent::RouteStatusUpdated { .. }
            | ClientEvent::RouteUpgraded { .. }
            | ClientEvent::PeerLinksFailed(_)
            | ClientEvent::PeerLinkCreated { .. }
            | ClientEvent::PeerLinkRemoved { .. }
            | ClientEvent::PeerLinkPairingCodeMinted { .. }
            | ClientEvent::SshHostsDiscovered(_)
            | ClientEvent::SshTunnelUpdated(_)
            | ClientEvent::CloudAuthStep(_)
            | ClientEvent::CloudSignedIn(_)
            | ClientEvent::CloudAccountTokenRotated(_)
            | ClientEvent::CloudSignedOut
            | ClientEvent::CloudEnvironmentsLoaded(_)
            | ClientEvent::ConnectHostSessionCached(_)
            | ClientEvent::ConnectHostSessionCleared(_)
            | ClientEvent::ThreadLaunchFailed { .. }
            | ClientEvent::MessageDispatchFailed { .. }
            | ClientEvent::QueuedRunEditFailed { .. }
            | ClientEvent::QueueChangeFailed { .. }
            | ClientEvent::BackgroundWorkRefusal { .. }
            | ClientEvent::ThreadForkFailed { .. }
            | ClientEvent::SideChatFailed { .. }
            | ClientEvent::AttachmentUploadFailed { .. }
            | ClientEvent::ProjectFileSaved(_)
            | ClientEvent::ProjectFileSaveFailed { .. }
    )
}

impl AppState {
    pub fn media_preview_key(thread_id: &str, path: &str) -> String {
        format!("media:{thread_id}:{path}")
    }

    pub fn open_html_artifact_in_browser(&mut self, attachment_id: &str) {
        if let Some(view) = self.html_views.get(attachment_id)
            && let Err(err) = view.open_in_browser(attachment_id)
        {
            self.error_banner = Some(err);
        }
    }

    /// Whether a window has the thread's conversation in it: its own, a side chat's tab, the
    /// Master chatbox, or the main one.
    pub(super) fn is_conversation_open(&self, thread_id: &str) -> bool {
        self.selected_thread.as_deref() == Some(thread_id)
            || self.popout_threads.contains_key(thread_id)
            || (self.is_master_conversation_shown() && self.is_master_thread(thread_id))
            || self.right_panel_by_thread.values().flat_map(|panel| &panel.surfaces).any(|surface| {
                matches!(
                    &surface.kind,
                    super::RightPanelSurfaceKind::SideChat { thread_id: side, .. } if side == thread_id
                )
            })
    }

    pub fn prefetch_thread_media(&mut self, thread_id: &str) {
        let live = self.connection.is_live() && self.bridge.is_some();
        let Some(items) = self.timelines.get(thread_id) else {
            return;
        };
        let rev = items.rev();
        let len = items.len();
        if self.media_prefetched_rev.get(thread_id) == Some(&(rev, live)) {
            return;
        }
        self.prefetch_media_in_range(thread_id, 0..len);
        self.media_prefetched_rev.insert(thread_id.to_owned(), (rev, live));
    }

    fn prefetch_media_in_range(&mut self, thread_id: &str, range: std::ops::Range<usize>) {
        let mut to_fetch_imgs: Vec<(String, serde_json::Value)> = Vec::new();
        let mut to_fetch_html: Vec<(String, String, f32)> = Vec::new();
        const MAX_PREFETCH_IMAGES: usize = 48;
        let mut queued_keys: HashSet<String> = HashSet::new();
        let queue_media_file = |path: &str,
                                queued_keys: &mut HashSet<String>,
                                to_fetch_imgs: &mut Vec<(String, serde_json::Value)>| {
            if to_fetch_imgs.len() >= MAX_PREFETCH_IMAGES {
                return;
            }
            let key = Self::media_preview_key(thread_id, path);
            if self.attachment_previews.contains_key(&key)
                || self.requested_asset_previews.contains(&key)
                || !queued_keys.insert(key.clone())
            {
                return;
            }
            let resource = serde_json::json!({
                "_tag": "media-file",
                "threadId": thread_id,
                "path": path,
            });
            to_fetch_imgs.push((key, resource));
        };
        let queue_markdown_images = |markdown: &str,
                                     queued_keys: &mut HashSet<String>,
                                     to_fetch_imgs: &mut Vec<(String, serde_json::Value)>| {
            for raw_src in crate::ui::timeline::extract_markdown_image_sources(markdown) {
                if let Some(norm) = crate::ui::timeline::normalize_markdown_image_path(&raw_src) {
                    queue_media_file(&norm, queued_keys, to_fetch_imgs);
                }
            }
        };
        if let Some(items) = self.timelines.get(thread_id) {
            let start = range.start.min(items.len());
            let end = range.end.min(items.len());
            for item in items[start..end].iter().rev() {
                match item {
                    TimelineItem::HtmlArtifact {
                        attachment_id,
                        title,
                        height,
                        ..
                    } => {
                        if !attachment_id.is_empty() {
                            to_fetch_html.push((attachment_id.clone(), title.clone(), *height));
                        }
                    }
                    TimelineItem::UserMessage {
                        text, attachments, ..
                    } if to_fetch_imgs.len() < MAX_PREFETCH_IMAGES => {
                        for att in attachments {
                            if !att.is_image() || att.id.is_empty() {
                                continue;
                            }
                            if self.attachment_previews.contains_key(&att.id)
                                || self.requested_asset_previews.contains(&att.id)
                                || !queued_keys.insert(att.id.clone())
                            {
                                continue;
                            }
                            let mut resource = serde_json::json!({
                                "_tag": "attachment",
                                "attachmentId": att.id,
                                "disposition": "inline",
                            });
                            if let Some(obj) = resource.as_object_mut() {
                                if !att.name.trim().is_empty() {
                                    obj.insert("fileName".to_owned(), serde_json::json!(att.name));
                                }
                                if !att.mime_type.trim().is_empty() {
                                    obj.insert(
                                        "mimeType".to_owned(),
                                        serde_json::json!(att.mime_type),
                                    );
                                }
                            }
                            to_fetch_imgs.push((att.id.clone(), resource));
                        }
                        queue_markdown_images(text, &mut queued_keys, &mut to_fetch_imgs);
                    }
                    TimelineItem::AssistantMessage { text, .. }
                    | TimelineItem::ProposedPlan { markdown: text, .. }
                        if to_fetch_imgs.len() < MAX_PREFETCH_IMAGES =>
                    {
                        queue_markdown_images(text, &mut queued_keys, &mut to_fetch_imgs);
                    }
                    TimelineItem::ToolCall {
                        viewed_image_path: Some(path),
                        ..
                    } if to_fetch_imgs.len() < MAX_PREFETCH_IMAGES => {
                        queue_media_file(path, &mut queued_keys, &mut to_fetch_imgs);
                    }
                    _ => {}
                }
            }
        }
        let mut html_requests: Vec<(String, String)> = Vec::new();
        let mut queued_html: HashSet<String> = HashSet::new();
        for (attachment_id, title, height) in to_fetch_html {
            let entry = self
                .html_views
                .entry(attachment_id.clone())
                .or_insert_with(|| InlineHtmlView::new(title.clone(), height));
            if entry.loaded_html.is_none()
                && entry.error.is_none()
                && !self.requested_html_artifacts.contains(&attachment_id)
                && queued_html.insert(attachment_id.clone())
            {
                html_requests.push((attachment_id, html_render_file_name(&title)));
            }
        }

        if !self.connection.is_live() {
            return;
        }
        let Some(bridge) = self.bridge.as_ref() else {
            return;
        };
        for (cache_key, resource) in to_fetch_imgs {
            self.requested_asset_previews.insert(cache_key.clone());
            bridge.send(ClientCommand::FetchAssetImage {
                cache_key,
                resource,
            });
        }
        for (attachment_id, file_name) in html_requests {
            self.requested_html_artifacts.insert(attachment_id.clone());
            bridge.send(ClientCommand::FetchAssetHtml {
                attachment_id,
                file_name,
            });
        }
    }

    /// Re-prefetches media for every currently open conversation (selected thread, popouts,
    /// and open right-panel side chats/subagents), clearing transient HTML load errors so
    /// previews recover automatically when connectivity returns.
    pub(super) fn prefetch_open_threads_media(&mut self) {
        let mut open_tids: Vec<String> = Vec::new();
        if let Some(tid) = self.selected_thread.as_ref() {
            open_tids.push(tid.clone());
        }
        for tid in self.popout_threads.keys() {
            if !open_tids.iter().any(|existing| existing == tid) {
                open_tids.push(tid.clone());
            }
        }
        if self.is_master_conversation_shown()
            && let Some(mtid) = self.master_thread_id()
            && !open_tids.iter().any(|existing| existing == mtid)
        {
            open_tids.push(mtid.to_owned());
        }
        for panel in self.right_panel_by_thread.values() {
            for surface in &panel.surfaces {
                if let super::RightPanelSurfaceKind::SideChat { thread_id, .. }
                | super::RightPanelSurfaceKind::Subagent { thread_id, .. } = &surface.kind
                    && !open_tids.iter().any(|existing| existing == thread_id)
                {
                    open_tids.push(thread_id.clone());
                }
            }
        }
        for tid in open_tids {
            if let Some(items) = self.timelines.get(&tid) {
                let mut had_error = false;
                for item in items {
                    if let TimelineItem::HtmlArtifact { attachment_id, .. } = item
                        && let Some(view) = self.html_views.get_mut(attachment_id)
                        && view.loaded_html.is_none()
                        && view.error.is_some()
                    {
                        view.clear_error();
                        had_error = true;
                    }
                }
                if had_error {
                    self.media_prefetched_rev.remove(&tid);
                }
            }
            self.prefetch_thread_media(&tid);
        }
    }

    pub fn retry_html_artifact(&mut self, attachment_id: &str, title: &str) {
        self.requested_html_artifacts.remove(attachment_id);
        if let Some(view) = self.html_views.get_mut(attachment_id) {
            view.clear_error();
        }
        if self.send_live(ClientCommand::FetchAssetHtml {
            attachment_id: attachment_id.to_owned(),
            file_name: html_render_file_name(title),
        }) {
            self.requested_html_artifacts
                .insert(attachment_id.to_owned());
        }
    }

    pub fn poll_bridge(&mut self) -> bool {
        let mut dirty = false;
        let is_dark = self.is_dark_theme();
        let waker = self.window_waker.clone();
        for view in self.html_views.values_mut() {
            if view.ensure_mounted(is_dark, waker.clone()) {
                dirty = true;
            }
            view.sync_theme(is_dark);
            if view.poll_height() {
                dirty = true;
            }
        }
        let events = match self.bridge.as_ref() {
            Some(bridge) => bridge.drain(),
            None => return dirty,
        };
        if events.is_empty() {
            return dirty;
        }
        for ev in coalesce_client_events(events) {
            self.apply_event(ev);
        }
        self.recent_activity.flush(false);
        self.master_feed.flush(false);
        true
    }

    pub fn apply_event(&mut self, ev: ClientEvent) {
        // Rebuild once on the next Activity render, even when an entire batch arrives.
        if matches!(&ev,
            ClientEvent::RecapActivity { .. } | ClientEvent::ShellLoaded(_)
            | ClientEvent::ArchivedThreadsLoaded(_) | ClientEvent::OlderSettledThreadsLoaded { .. }
            | ClientEvent::ThreadUpdated(_)
            | ClientEvent::ThreadPatched { .. } | ClientEvent::ThreadRemoved(_)
        ) {
            self.usage_activity.take();
        }
        if self.cancelled_connects > 0 && !outlives_cancelled_connect(&ev) {
            return;
        }
        // These can change which workspace is on screen.
        let may_move = matches!(&ev,
            ClientEvent::Connected { .. } | ClientEvent::ShellLoaded(_)
            | ClientEvent::ThreadUpdated(_) | ClientEvent::ThreadPatched { .. }
            | ClientEvent::ThreadRemoved(_) | ClientEvent::ThreadLaunched(_)
            | ClientEvent::ThreadLaunchFailed { .. } | ClientEvent::WorktreeSetupUpdated { .. }
            | ClientEvent::ThreadProjectionMeta { .. }
            | ClientEvent::ArchivedThreadsLoaded(_) | ClientEvent::ProjectsEnriched(_)
            | ClientEvent::ProjectUpdated(_) | ClientEvent::ProjectRemoved(_)
        );
        self.handle_event(ev);
        if may_move {
            self.sync_active_workspace();
        }
    }

    /// A thread's run is over: the user has seen that if the thread is on screen, where the files
    /// the run left behind are shown too.
    fn finish_run(&mut self, thread_id: String, is_side_chat: bool) {
        if self.selected_thread.as_ref() == Some(&thread_id) {
            self.disarm_esc_stop();
        }
        let on_screen = if is_side_chat {
            self.is_side_chat_actively_visible(&thread_id)
        } else {
            self.selected_thread.as_deref() == Some(thread_id.as_str())
        };
        self.note_finished_run(&thread_id);
        self.mark_usage_bar_dirty();
        if self.background_side_sub_threads.remove(&thread_id)
            && !self.keeps_side_thread_subscription(&thread_id)
        {
            self.send_live(ClientCommand::UnsubscribeSideThread(thread_id.clone()));
        }
        if on_screen {
            self.load_visible_workspace();
        }
    }

    pub(super) fn subscribe_missing_visible_timelines(&mut self, skip_loading_and_drafts: bool) {
        let sel_missing = self.selected_thread.clone().filter(|tid| {
            !self.timelines.contains_key(tid)
                && (!skip_loading_and_drafts
                    || (!self.draft_threads.contains(tid) && !self.loading_threads.contains(tid)))
        });
        let side_missing = self
            .active_right_panel_side_chat_id()
            .map(str::to_owned)
            .filter(|tid| {
                !self.timelines.contains_key(tid)
                    && (!skip_loading_and_drafts || !self.loading_threads.contains(tid))
            });
        let need_master_sub = self.is_master_surface_visible()
            && self
                .home_master_thread_id()
                .is_some_and(|tid| {
                    let is_home_focused = self.is_focused_env_home_master();
                    if is_home_focused {
                        self.selected_thread.as_deref() != Some(tid)
                            && side_missing.as_deref() != Some(tid)
                            && (!skip_loading_and_drafts
                                || (!self.timelines.contains_key(tid)
                                    && !self.loading_threads.contains(tid)))
                    } else {
                        self.home_master_timeline_slice().is_empty()
                    }
                });
        if let Some(bridge) = self.bridge.as_ref() {
            if let Some(tid) = sel_missing {
                self.loading_threads.insert(tid.clone());
                bridge.send(ClientCommand::SelectThread(tid));
            }
            if let Some(stid) = side_missing {
                self.loading_threads.insert(stid.clone());
                bridge.send(ClientCommand::SubscribeSideThread {
                    thread_id: stid,
                    after_sequence: None,
                });
            }
        }
        if need_master_sub {
            self.ensure_master_subscribed();
        }
    }

    /// Reconciles optimistic `starting` status, clears unseen completion flags when a thread
    /// resumes working, and detects `working/waiting -> done` transitions.
    ///
    /// When `overwrite_completed_at` is `true` (e.g. a patch that omitted `latestRunCompletedAt`),
    /// `thread.latest_run_completed_at` is always stamped with the completion time; otherwise it is
    /// only filled in when empty. Returns `true` if the thread just transitioned to done.
    fn reconcile_thread_runtime_update(
        &mut self,
        thread: &mut ThreadShell,
        was_active: bool,
        overwrite_completed_at: bool,
        now_ts: Option<&str>,
    ) -> bool {
        if thread.is_working_or_waiting() {
            self.optimistic_running_threads.remove(&thread.id);
        } else if self.in_flight_launches.contains_key(&thread.id) {
            // `orchestration.launchThread` (including git worktree creation) is still in
            // flight; keep showing `starting` instead of flashing back to `idle`.
            thread.set_optimistic_runtime_status("starting");
        } else if let Some(sent_at) = self.optimistic_running_threads.get(&thread.id).copied() {
            if sent_at.elapsed() < Duration::from_millis(3000) {
                // A pre-send shell update arrived right after Enter; preserve optimistic
                // `starting` state until the server's active run update lands.
                thread.set_optimistic_runtime_status("starting");
            } else {
                self.optimistic_running_threads.remove(&thread.id);
            }
        }
        if thread.is_working_or_waiting() {
            self.thread_completed_unseen.remove(&thread.id);
            return false;
        }
        let now_done = was_active
            && !thread.needs_attention()
            && !thread.is_settled()
            && !thread.is_archived();
        if now_done {
            let prev_ms = thread
                .latest_run_completed_at
                .as_deref()
                .and_then(crate::protocol::parse_iso8601_utc_ms)
                .unwrap_or(0);
            let ts = now_ts.map(str::to_owned).unwrap_or_else(|| {
                crate::protocol::iso8601_utc_from_epoch_ms(
                    self.adjusted_epoch_ms().max(prev_ms.saturating_add(1)),
                )
            });
            if overwrite_completed_at
                || thread
                    .latest_run_completed_at
                    .as_deref()
                    .is_none_or(str::is_empty)
            {
                thread.latest_run_completed_at = Some(Box::<str>::from(ts.as_str()));
            }
            self.observed_completed_at.insert(thread.id.clone(), ts);
        }
        now_done
    }

    fn finalize_thread_update(&mut self, thread_id: String, now_done: bool, is_side: bool) {
        let is_selected = self.selected_thread.as_deref() == Some(thread_id.as_str());
        if now_done {
            self.finish_run(thread_id.clone(), is_side);
        }
        self.follow_read_state(&thread_id);
        self.last_working_tick_sec = self.adjusted_epoch_ms().div_euclid(1000);
        self.detect_and_prefetch_idle_threads();
        self.note_thread_news(Some(&thread_id), Instant::now());
        self.sync_dock_badge();
        if is_selected {
            self.ensure_active_workspace_snapshot(false);
            self.refresh_active_thread_linked_prs(Instant::now());
        }
    }

    /// Marks an off-screen cached/hydrated focused-server thread stale when its `ThreadShell`
    /// reports new timeline activity (including same-run item additions or runtime status shifts).
    fn note_focused_shell_timeline_staleness(
        &mut self,
        prev: Option<&ThreadShell>,
        next: &ThreadShell,
    ) {
        if self.is_conversation_open(&next.id) || self.draft_threads.contains(&next.id) {
            return;
        }
        if !self.timelines.contains_key(&next.id)
            && !self.cached_thread_pages.contains_key(&next.id)
        {
            return;
        }
        let shell_changed = prev.is_some_and(|p| thread_shell_timeline_changed(p, next));
        let slice_stale = self.timeline_slice_is_stale_for_thread(
            &self.environment.environment_id,
            next,
        );
        if shell_changed || next.is_working_or_waiting() || slice_stale {
            self.focused_stale_timelines.insert(next.id.clone());
            if shell_changed && !next.is_working_or_waiting() {
                self.focused_stale_idle_due.insert(next.id.clone());
            }
        }
    }

    /// Refreshes VCS status when the server updates the active thread's branch in place (for
    /// example, renaming a freshly created temporary worktree branch to `t3/<slug>` while
    /// `worktree_path` stays unchanged so `sync_active_workspace` is a no-op).
    fn sync_selected_branch_rename(
        &mut self,
        thread_id: &str,
        prev_branch: Option<&str>,
        new_branch: Option<&str>,
    ) {
        if self.selected_thread.as_deref() != Some(thread_id)
            || self.is_thread_preparing_worktree(thread_id)
        {
            return;
        }
        let Some(next) = new_branch.map(str::trim).filter(|b| !b.is_empty()) else {
            return;
        };
        if prev_branch.map(str::trim) == Some(next) {
            return;
        }
        // Only refresh here when the workspace cwd itself didn't change (a cwd change already
        // clears and reloads VCS via `sync_active_workspace`).
        if self.shown_workspace.cwd != self.active_workspace_cwd() {
            return;
        }
        let stale = self
            .vcs_status
            .as_ref()
            .and_then(|s| s.ref_name.as_deref())
            != Some(next);
        if stale {
            if let Some(status) = self.vcs_status.as_mut() {
                status.ref_name = Some(next.to_owned());
            }
            self.refresh_vcs();
        }
    }

    fn handle_event(&mut self, ev: ClientEvent) {
        match ev {
            ClientEvent::ConnectCancelled => {
                self.cancelled_connects = self.cancelled_connects.saturating_sub(1);
            }
            ClientEvent::Connecting(url) => {
                self.reset_scratch();
                self.connection = ConnectionState::Connecting(url);
                self.error_banner = None;
                self.connect_error = None;
            }
            ClientEvent::LocalServerState { running, base_url } => {
                self.local_server_running = running;
                self.local_server_url = base_url;
            }
            ClientEvent::ManagedLocalServerStarted {
                environment_id,
                label,
                base_url,
                bearer_token,
            } => {
                self.local_server_running = true;
                self.local_server_url = Some(base_url.clone());
                let resolved_label = if label.trim().is_empty() {
                    "This computer".to_owned()
                } else {
                    label
                };
                let is_elsewhere = self.connection.is_live()
                    || (self.is_connecting() && !self.is_starting_local_server());
                if !is_elsewhere {
                    self.connect_managed_local_server(environment_id, base_url, bearer_token);
                } else {
                    // Register the real descriptor identity and connect the newly started local
                    // server simultaneously alongside connected remote environments!
                    let route = super::env_catalog::make_direct_route(
                        &base_url,
                        bearer_token.clone(),
                        false,
                        true,
                    );
                    super::env_catalog::upsert_catalog_environment(
                        &mut self.persisted.environment_catalog,
                        &environment_id,
                        &resolved_label,
                        None,
                        true,
                        route,
                    );
                    let saved = SavedEnvironment {
                        id: environment_id,
                        label: resolved_label,
                        base_url,
                        bearer_token,
                        managed_local: true,
                        paired_over_https: false,
                    };
                    upsert_front_by(&mut self.persisted.saved_environments, saved, |a, b| {
                        a.id == b.id
                            && !a.paired_over_https
                            && Self::is_loopback_origin(&a.base_url)
                    });
                    self.save_persisted();
                    self.set_notice_banner("Local environment started.");
                }
            }
            ClientEvent::RouteUpgraded {
                route_id,
                base_url,
                via_t3_connect,
                paired_over_https,
            } => {
                // Live transport upgrade for the SAME verified environment: update route/connection
                // metadata without calling `reset_server_session_state`, preserving all unsaved
                // files, Git drafts, composer drafts, timelines, terminals, and browser tabs!
                self.connection = ConnectionState::Connected {
                    base_url: base_url.clone(),
                    ws_live: true,
                };
                self.active_route_id = Some(route_id);
                self.connected_via_t3_connect = via_t3_connect;
                self.refused_route_ids.clear();
                self.record_active_in_catalog(&base_url, "", paired_over_https, via_t3_connect);
                self.save_persisted();
            }
            ClientEvent::RouteStatusUpdated {
                active_route_id,
                refused_route_ids,
            } => {
                self.active_route_id = active_route_id;
                self.refused_route_ids = refused_route_ids;
            }
            ClientEvent::LocalServersDiscovered(found) => {
                self.finish_refresh_spin(RefreshTarget::LocalServers);
                self.discovered_local_servers = found;
                self.rebind_catalog_local_ports();
                // If local_environment_enabled is true and we are already connected to a remote
                // server, auto-register a running local server in the catalog if it isn't there yet
                // (only when saved_environments already knew it and it isn't explicitly disabled).
                if self.persisted.local_environment_enabled && !self.suppress_auto_connect {
                    for srv in self.discovered_local_servers.clone() {
                        let explicitly_disabled = self
                            .persisted
                            .environment_catalog
                            .iter()
                            .any(|e| e.environment_id == srv.environment_id && !e.enabled);
                        if explicitly_disabled {
                            continue;
                        }
                        if let Some(token) = self.reusable_loopback_token(&srv.environment_id) {
                            let managed =
                                self.local_server_url.as_deref() == Some(srv.origin.as_str());
                            let route = super::env_catalog::make_direct_route(
                                &srv.origin,
                                token,
                                false,
                                managed,
                            );
                            super::env_catalog::upsert_catalog_environment(
                                &mut self.persisted.environment_catalog,
                                &srv.environment_id,
                                &srv.label,
                                None,
                                true,
                                route,
                            );
                        }
                    }
                }
                // If not connected yet and auto-connect + local environment are enabled, rebind
                // seamlessly if a running local server matches a saved enabled environmentId.
                if !self.connection.is_live()
                    && !matches!(
                        self.connection,
                        ConnectionState::Connecting(_) | ConnectionState::Offline { .. }
                    )
                    && self.persisted.local_environment_enabled
                    && self.persisted.auto_connect_on_startup
                    && !self.suppress_auto_connect
                    && !self.auto_connect_paused
                {
                    let matched = self.discovered_local_servers.iter().find_map(|srv| {
                        let explicitly_disabled = self
                            .persisted
                            .environment_catalog
                            .iter()
                            .any(|e| e.environment_id == srv.environment_id && !e.enabled);
                        if explicitly_disabled {
                            return None;
                        }
                        let bearer_token = self.reusable_loopback_token(&srv.environment_id)?;
                        Some(SavedEnvironment {
                            id: srv.environment_id.clone(),
                            label: srv.label.clone(),
                            base_url: srv.origin.clone(),
                            bearer_token,
                            managed_local: false,
                            paired_over_https: false,
                        })
                    });
                    if let Some(server) = matched {
                        self.connect_saved_environment(server);
                    }
                }
            }
            ClientEvent::SshHostsDiscovered(found) => {
                self.finish_refresh_spin(RefreshTarget::SshHosts);
                self.discovered_ssh_hosts = found;
            }
            ClientEvent::SshTunnelUpdated(info) => {
                self.active_ssh_tunnel = info;
            }
            ClientEvent::SshPasswordPrompt {
                target,
                destination,
                prompt,
                auth_mode,
                credential,
                expected_environment_id,
            } => {
                self.connect_request = None;
                self.connect_error = None;
                self.pending_ssh_password_prompt = Some(SshPasswordPromptState {
                    target: *target,
                    destination,
                    prompt,
                    auth_mode,
                    credential,
                    expected_environment_id,
                });
                self.ssh_password_input = TextEdit::new("");
                self.ssh_password_input.focused = true;
                self.connect_tab = ConnectModalTab::Ssh;
                self.active_modal = ActiveModal::Connect;
            }
            ClientEvent::Connected {
                base_url,
                bearer_token,
                descriptor,
                ws_live,
                paired_over_https,
                via_t3_connect,
            } => {
                let prev_server_key = self
                    .last_connected_server_key
                    .clone()
                    .or_else(|| self.draft_keeper.server.clone())
                    .or_else(|| {
                        matches!(self.connection, ConnectionState::Connected { .. })
                            .then(|| self.draft_server_key())
                            .flatten()
                    });
                self.connection = ConnectionState::Connected {
                    base_url: base_url.clone(),
                    ws_live,
                };
                self.connected_via_t3_connect = via_t3_connect;
                self.cloud_busy = false;
                self.host_cloud_link_state = None;
                self.host_cloud_link_busy = false;
                self.pending_connect_approval = None;
                self.connect_request = None;
                self.connect_error = None;
                // What was typed to get in has done its job, and belongs to no other server.
                self.clear_credential();
                self.ssh_credential = TextEdit::new("");
                self.credential_visible = false;
                self.reset_scratch();
                self.pending_ssh_password_prompt = None;
                self.ssh_password_input = TextEdit::new("");
                self.keep_threads_of_open_server(&descriptor.environment_id);
                self.environment = (*descriptor).clone();
                self.last_connected_env_id = Some(descriptor.environment_id.clone());
                let next_server_key = self.draft_server_key();
                self.last_connected_server_key = next_server_key.clone();
                let same_environment =
                    prev_server_key.is_some() && prev_server_key == next_server_key;
                self.thread_changes_socket(ws_live);
                if self.active_modal == ActiveModal::Connect {
                    self.active_modal = ActiveModal::None;
                }
                let parked = self
                    .other_servers
                    .list()
                    .iter()
                    .position(|o| o.id == descriptor.environment_id)
                    .map(|idx| self.other_servers.list_mut().remove(idx));
                if !same_environment
                    && prev_server_key.is_some()
                    && self.other_servers.list().is_empty()
                {
                    self.clear_nav_history();
                }
                self.reset_server_session_state(same_environment);
                if let Some(mut parked) = parked
                    && !same_environment
                {
                    // Only the ID matches so far. What was typed for another origin stays with it.
                    let is_same_origin = parked.live.draft_server_key.is_some()
                        && parked.live.draft_server_key == next_server_key;
                    self.put_pooled_drafts_away(&mut parked);
                    if is_same_origin {
                        let live = std::mem::take(&mut *parked.live);
                        self.unsaved_files = live.unsaved_files;
                        self.git_drafts = live.git_drafts;
                        self.last_open_files = live.last_open_files;
                        self.composer_drafts = live.composer_drafts;
                        if !live.composer_content.is_empty() {
                            self.set_composer(live.composer_content);
                        }
                        self.composer_stashes = live.composer_stashes;
                        self.composer_aside = live.composer_aside;
                        self.returned_messages = live.returned_messages;
                        self.side_chat_composers = live.side_chat_composers;
                        self.popout_composers = live.popout_composers;
                        self.pr_reply = live.pr_reply;
                        self.pr_reply_drafts = live.pr_reply_drafts;
                        self.pr_reviews = live.pr_reviews;
                        self.task_drafts = live.task_drafts;
                        self.workflow_replies = live.workflow_replies;
                        self.draft_threads = live.draft_threads;
                        self.draft_thread_worktree = live.draft_thread_worktree;
                        self.draft_thread_base_ref = live.draft_thread_base_ref;
                        self.draft_thread_pr_links = live.draft_thread_pr_links;
                        self.forked_worktree_pending = live.forked_worktree_pending;
                        self.right_panel_by_thread = live.right_panel_by_thread;
                        if self.selected_thread.is_none() {
                            self.selected_thread = live.selected_thread;
                        }
                    }
                }
                self.restore_drafts();
                let _ = self.upload_pending_attachments(same_environment);
                self.hydrate_cached_thread_pages(&descriptor.environment_id);
                self.detach_terminal();
                if same_environment {
                    self.resume_pull_request_views();
                    self.resume_open_issue();
                    self.recap_socket_changed(ws_live);
                    if ws_live {
                        self.load_visible_workspace();
                        if let Some(tid) = self.selected_thread.clone() {
                            self.sync_worktree_setup_subscription(&tid);
                        }
                        self.prefetch_open_threads_media();
                    }
                    self.lose_sidebar_search();
                    self.lose_palette_thread_search();
                    if ws_live {
                        self.retry_sidebar_search();
                        self.retry_palette_thread_search();
                    }
                } else {
                    self.reset_sidebar_search();
                    self.reset_palette_thread_search_state(true);
                    self.failed_launch_drafts.clear();
                }

                let bearer_for_catalog = bearer_token.clone();
                if via_t3_connect {
                    // Persist last connected T3 Connect environment ID + friendly label;
                    // the 1-hour DPoP token itself is persisted via `ConnectHostSessionCached`.
                    self.persisted.last_connect_environment_id =
                        Some(descriptor.environment_id.clone());
                    if !descriptor.label.trim().is_empty() {
                        self.persisted.last_connect_environment_label =
                            Some(descriptor.label.clone());
                    }
                    self.persisted.active_environment_id = Some(descriptor.environment_id.clone());
                    // Hydrate the cloud machine list lazily now that the workspace is live
                    // (deferred during cold-start auto-connect to avoid slowing startup).
                    if self.cloud_environments.is_empty() && self.cloud_account().is_some() {
                        self.cloud_refresh_environments();
                    }
                } else if let Some(tunnel) = self.active_ssh_tunnel.as_ref() {
                    self.persisted.last_connect_environment_id = None;
                    let (user, host) = match tunnel.destination.split_once('@') {
                        Some((u, h)) => (Some(u.to_owned()), h.to_owned()),
                        None => (None, tunnel.destination.clone()),
                    };
                    let saved = crate::storage::SavedSshTarget {
                        host,
                        user,
                        ssh_port: tunnel.ssh_port,
                        remote_port: tunnel.remote_port,
                        label: (!descriptor.label.trim().is_empty())
                            .then(|| descriptor.label.clone()),
                        environment_id: (!descriptor.environment_id.trim().is_empty())
                            .then(|| descriptor.environment_id.clone()),
                        bearer_token,
                    };
                    upsert_front_by(&mut self.persisted.saved_ssh_targets, saved, |a, b| {
                        a.host == b.host
                            && a.user == b.user
                            && a.ssh_port == b.ssh_port
                            && a.remote_port == b.remote_port
                    });
                    self.persisted.active_environment_id = Some(descriptor.environment_id);
                } else {
                    self.persisted.last_connect_environment_id = None;
                    let saved = SavedEnvironment {
                        id: descriptor.environment_id.clone(),
                        label: descriptor.label.clone(),
                        base_url: base_url.clone(),
                        bearer_token,
                        managed_local: self.local_server_url.as_deref() == Some(base_url.as_str()),
                        paired_over_https,
                    };
                    // Only update by self-asserted `environment_id` across differing URLs when both
                    // entries are unencrypted loopback servers (where ephemeral local ports rotate);
                    // remote origins must match `base_url` exactly so one server cannot overwrite
                    // another's saved record by claiming its `environment_id`.
                    upsert_front_by(&mut self.persisted.saved_environments, saved, |a, b| {
                        a.base_url == b.base_url
                            || (a.id == b.id
                                && !a.paired_over_https
                                && !b.paired_over_https
                                && Self::is_loopback_origin(&a.base_url)
                                && Self::is_loopback_origin(&b.base_url))
                    });
                    self.persisted.active_environment_id = Some(descriptor.environment_id);
                }
                self.record_active_in_catalog(
                    &base_url,
                    &bearer_for_catalog,
                    paired_over_https,
                    via_t3_connect,
                );
                self.last_connected_server_key = self.draft_server_key();
                self.save_persisted();

                // Quietly fetch open PRs (scoped to tracked projects, limit 99, unstarved by
                // merged/closed history) plus open issues when off the PRs tab so Hub, the sidebar
                // badge, Cmd+K, and first visit to Issues are warm immediately, using an epoch so
                // stale warm-cached open PRs that merged externally are pruned on completion.
                if ws_live && self.active_tab != WorkspaceTab::PullRequests {
                    let now = Instant::now();
                    if !self.is_pr_env_rate_limited(None, now) {
                        self.refresh_focused_pull_requests_opts(true, false, false, true);
                    }
                    if !self.is_issue_env_rate_limited(None, now)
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
                        self.issue_last_refreshed_at = Some(now);
                    }
                }
                if self.active_modal == ActiveModal::Settings {
                    self.send_live(ClientCommand::SubscribeAuthAccess);
                    self.send_live(ClientCommand::LoadPeerLinks);
                    self.send_live(ClientCommand::FetchHostCloudLinkState);
                    self.refresh_guest_shares();
                } else if !via_t3_connect && self.cloud_account().is_some() {
                    self.send_live(ClientCommand::FetchHostCloudLinkState);
                }
                match self.active_tab {
                    WorkspaceTab::PullRequests => self.refresh_prs_and_issues(),
                    WorkspaceTab::Automations => self.refresh_automations(),
                    WorkspaceTab::Usage => self.refresh_usage_summary(),
                    _ => {}
                }
                if ws_live {
                    if !self.scheduled_tasks_subscribed {
                        self.scheduled_tasks_subscribed = true;
                        self.scheduled_tasks_feed = FeedState::Loading;
                        self.send_live(ClientCommand::SubscribeScheduledTasks);
                    }
                    self.ensure_active_workspace_snapshot(false);
                    self.mark_usage_bar_dirty();
                }
            }
            ClientEvent::CloudAuthStep(step) => {
                self.cloud_busy = false;
                match &step {
                    ClerkAuthStep::AwaitingEmailCode { .. }
                    | ClerkAuthStep::AwaitingSecondFactor { .. } => {
                        self.cloud_code_input = TextEdit::new("");
                        self.cloud_code_input.focused = true;
                    }
                    ClerkAuthStep::AwaitingPassword { .. } => {
                        self.cloud_password_input = TextEdit::new("");
                        self.cloud_password_input.focused = true;
                    }
                    ClerkAuthStep::Idle => {}
                }
                self.cloud_auth_step = step;
            }
            ClientEvent::CloudSignedIn(acct) => {
                let label = if acct.email.is_empty() {
                    "T3 Connect".to_owned()
                } else {
                    acct.email.clone()
                };
                self.cloud_busy = false;
                self.finish_refresh_spin(RefreshTarget::CloudEnvironments);
                self.cloud_auth_step = ClerkAuthStep::Idle;
                self.error_banner = None;
                self.set_notice_banner(format!("Signed in to T3 Connect ({label})"));
                self.persisted.cloud_account = Some(acct);
                let _ = self.ensure_dpop_keypair();
                self.save_persisted();
                self.cloud_refresh_environments();
            }
            ClientEvent::CloudAccountTokenRotated(new_token) => {
                self.cloud_token_rotated(super::other_servers::TokenRotationSource::Focused, new_token);
            }
            ClientEvent::CloudSignedOut => {
                self.reset_recaps();
                self.recent_activity = Default::default();
                self.master_feed.clear_all();
                self.fail_hub_attachments_without_server();
                self.clear_cloud_auth_state();
                if self.bridge.is_some() {
                    clear_warm_cache();
                }
                self.set_notice_banner("Signed out of T3 Connect");
            }
            ClientEvent::CloudEnvironmentsLoaded(envs) => {
                self.cloud_busy = false;
                self.finish_refresh_spin(RefreshTarget::CloudEnvironments);
                self.cloud_environments_error = None;
                self.cloud_environments = envs.clone();
                if self.persisted.cached_cloud_environments != envs {
                    self.persisted.cached_cloud_environments = envs;
                    self.save_persisted();
                }
            }
            ClientEvent::CloudEnvironmentsLoadFailed(err) => {
                self.cloud_busy = false;
                self.finish_refresh_spin(RefreshTarget::CloudEnvironments);
                self.cloud_environments_error = Some(err);
                for env in &mut self.cloud_environments {
                    if env.live_status.is_none() {
                        env.live_status = Some("offline".to_owned());
                    }
                }
            }
            ClientEvent::HostCloudLinkStateLoaded(st) => {
                self.host_cloud_link_state = Some(st);
            }
            ClientEvent::HostT3ConnectLinkFinished(res) => {
                self.host_cloud_link_busy = false;
                match res {
                    Ok(_) => {
                        let label = if self.environment.label.trim().is_empty() {
                            "This host".to_owned()
                        } else {
                            self.environment.label.clone()
                        };
                        self.clear_error_banner();
                        self.set_notice_banner(format!(
                            "T3 Connect enabled on {label}. Refreshing linked machines…"
                        ));
                    }
                    Err(err) => {
                        self.set_error_banner(err);
                    }
                }
            }
            ClientEvent::ConnectionOffline { label, detail } => {
                self.cloud_busy = false;
                self.usage_loading = false;
                self.usage_awaiting_fresh = false;
                self.usage_bar.reset_for_server_change();
                self.clear_in_flight_refresh_spins();
                self.loading_threads.clear();
                self.lose_sidebar_search();
                self.lose_palette_thread_search();
                match &mut self.connection {
                    ConnectionState::Connected { ws_live, .. } => {
                        *ws_live = false;
                    }
                    _ => {
                        self.connection = ConnectionState::Offline { label, detail };
                    }
                }
                self.host_resources.mark_disconnected();
                self.scoped_diff_offline();
            }
            ClientEvent::ConnectHostSessionCached(sess) => {
                self.persisted
                    .opened_connect_servers
                    .insert(sess.environment_id.clone(), sess.label.clone());
                self.persisted
                    .cached_connect_sessions
                    .insert(sess.environment_id.clone(), *sess);
                self.save_persisted();
            }
            ClientEvent::ConnectHostSessionCleared(env_id) => {
                if self
                    .persisted
                    .cached_connect_sessions
                    .remove(&env_id)
                    .is_some()
                {
                    self.save_persisted();
                }
            }
            ClientEvent::ConnectApprovalPending {
                environment_id,
                label,
                verification_code,
            } => {
                self.cloud_busy = false;
                self.connect_error = None;
                self.connection = ConnectionState::Disconnected;
                self.active_modal = ActiveModal::Connect;
                self.connect_tab = ConnectModalTab::T3Connect;
                self.approval_cmd_copy.reset();
                self.approval_code_copy.reset();
                self.pending_connect_approval = Some(ConnectApprovalPrompt {
                    environment_id,
                    label: label.clone(),
                    verification_code: verification_code.clone(),
                });
                self.notice_banner = Some(format!(
                    "Approve this device ({verification_code}) on {label}, then click Retry."
                ));
            }
            ClientEvent::SessionLoaded(sess) => {
                self.auth_session = sess;
                self.try_deliver_pending_wake_recap();
            }
            ClientEvent::SessionRevoked(reason) => {
                self.recent_activity = Default::default();
                // Immediately drop dead session & clear cached bearer credentials for this server
                // across direct, SSH, and T3 Connect representations.
                let revoked_url = match &self.connection {
                    ConnectionState::Connected { base_url, .. } => Some(base_url.clone()),
                    ConnectionState::Connecting(url) => Some(url.clone()),
                    ConnectionState::Offline { .. } | ConnectionState::Disconnected => None,
                };
                let revoked_env_id = self.environment.environment_id.clone();
                if !revoked_env_id.is_empty() {
                    self.persisted
                        .cached_connect_sessions
                        .remove(&revoked_env_id);
                }
                if let Some(url) = revoked_url.as_deref() {
                    for env in &mut self.persisted.saved_environments {
                        if env.base_url == url {
                            env.bearer_token.clear();
                        }
                    }
                }
                let active_ssh_dest = self.active_ssh_tunnel.as_ref().map(|t| {
                    (t.destination.clone(), t.ssh_port, t.remote_port)
                });
                for ssh in &mut self.persisted.saved_ssh_targets {
                    let matches_tunnel = active_ssh_dest.as_ref().is_some_and(|(dest, sp, rp)| {
                        let target_dest = match ssh.user.as_deref() {
                            Some(u) if !u.is_empty() => format!("{u}@{}", ssh.host),
                            _ => ssh.host.clone(),
                        };
                        target_dest == *dest && ssh.ssh_port == *sp && ssh.remote_port == *rp
                    });
                    let matches_env = !revoked_env_id.is_empty()
                        && ssh.environment_id.as_deref() == Some(revoked_env_id.as_str());
                    if matches_tunnel || matches_env {
                        ssh.bearer_token.clear();
                    }
                }
                self.scrub_revoked_catalog_tokens(&revoked_env_id, revoked_url.as_deref());
                self.save_persisted();
                self.master_feed.clear_all();
                self.fail_hub_attachments_without_server();
                if self.bridge.is_some() {
                    clear_warm_cache();
                }
                self.clear_credential();
                self.ssh_credential = TextEdit::new("");
                self.auth_session = AuthSessionState::default();
                self.connection = ConnectionState::Disconnected;
                self.connected_via_t3_connect = false;
                self.last_connected_server_key = None;
                self.environment = EnvironmentDescriptor::disconnected();
                self.projects.clear();
                self.threads.clear();
                self.selected_thread = None;
                self.clear_nav_history();
                self.reset_server_session_state(false);
                self.connect_request = None;
                self.active_modal = ActiveModal::Connect;
                self.connect_error = Some(crate::protocol::redact_sensitive_text(&reason));
            }
            ClientEvent::IdentityMismatch {
                base_url,
                expected_id,
                actual_id,
                actual_label,
            } => {
                self.connection = ConnectionState::Disconnected;
                self.active_modal = ActiveModal::Connect;
                self.connect_error = None;
                self.clear_filled_in_credential();
                self.pending_identity_mismatch = Some(IdentityMismatchPrompt {
                    base_url,
                    expected_id,
                    actual_id,
                    actual_label,
                    request: self.connect_request.take(),
                });
            }
            ClientEvent::RuntimeResponseFinished { key, result } => {
                self.finish_runtime_response(&key, result);
            }
            ClientEvent::RuntimeRequestUpdated {
                thread_id,
                request_id,
                status,
                response_mode,
                answers,
            } => {
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    crate::protocol::apply_runtime_request_update(
                        items,
                        &request_id,
                        &status,
                        response_mode,
                        answers,
                    );
                }
                self.prune_answer_drafts(&thread_id);
            }
            ClientEvent::WsStatus(live) => {
                if !live {
                    self.cancel_in_flight_workspace_snapshots();
                    self.host_resources.mark_disconnected();
                    let cur_env = self.environment.environment_id.clone();
                    self.clear_master_prefetches_for_env(&cur_env);
                }
                if !live && !self.runtime_requests.sending.is_empty() {
                    self.runtime_requests.sending.clear();
                    self.set_error_banner(
                        "Connection lost. Check the request status before retrying.",
                    );
                }
                if let ConnectionState::Connected { ws_live, .. } = &mut self.connection {
                    *ws_live = live;
                    self.recap_socket_changed(live);
                }
                self.thread_changes_socket(live);
                if live {
                    if !self.scheduled_tasks_subscribed {
                        self.scheduled_tasks_subscribed = true;
                        self.scheduled_tasks_feed = FeedState::Loading;
                        self.send_live(ClientCommand::SubscribeScheduledTasks);
                    }
                    if !self.threads.is_empty() {
                        self.try_deliver_pending_wake_recap();
                    }
                    self.reattach_terminal();
                    self.load_visible_workspace();
                    self.reload_after_reconnect();
                    let retried_failed_uploads = self.upload_pending_attachments(true);
                    self.reload_item_details();
                    self.resume_open_issue();
                    self.pr_follow.clear_linked_reads();
                    self.refresh_active_thread_linked_prs(Instant::now());
                    if self.cloud_account().is_some() && self.cloud_environments_error.is_some() {
                        self.cloud_refresh_environments();
                    }
                    if !self.thread_search_pending {
                        self.retry_sidebar_search();
                    }
                    if !self.palette_thread_search_pending {
                        self.retry_palette_thread_search();
                    }
                    if retried_failed_uploads
                        && self
                            .error_banner
                            .as_deref()
                            .is_some_and(|e| e.starts_with("Attachment upload failed"))
                    {
                        self.clear_error_banner();
                    }
                } else {
                    self.forget_requests_in_flight();
                    self.scoped_diff_offline();
                    self.lose_sidebar_search();
                    self.lose_palette_thread_search();
                }
                if live {
                    if let Some(err) = self.error_banner.as_deref() {
                        let lower = err.to_ascii_lowercase();
                        if lower.contains("http 530")
                            || lower.contains("tunnel unreachable")
                            || lower.contains("temporarily unavailable")
                        {
                            self.clear_error_banner();
                        }
                    }
                    self.subscribe_missing_visible_timelines(false);
                    if self.is_master_page_active() {
                        self.prefetch_recent_master_previews();
                    }
                    self.prefetch_open_threads_media();
                    self.ensure_active_workspace_snapshot(false);
                    if self.shows_live_host_resources() {
                        self.request_host_resources_if_needed(Instant::now(), true);
                    }
                }
            }
            ClientEvent::ServerConfigLoaded(cfg) => {
                let cfg = *cfg;
                self.usage_loading = false;
                self.finish_refresh_spin(RefreshTarget::Providers);
                self.finish_refresh_spin(RefreshTarget::Usage);
                if let Some(env) = cfg.environment.as_ref() {
                    if let Some(on_demand) = env.capabilities.provider_workspace_snapshots_on_demand
                    {
                        self.environment
                            .capabilities
                            .provider_workspace_snapshots_on_demand = Some(on_demand);
                    }
                    if env.capabilities.host_pressure.is_some() {
                        self.environment.capabilities.host_pressure = env.capabilities.host_pressure;
                    }
                    if env.capabilities.thread_force_stop.is_some() {
                        self.environment.capabilities.thread_force_stop =
                            env.capabilities.thread_force_stop;
                    }
                    if env.capabilities.thread_handoff_blocked.is_some() {
                        self.environment.capabilities.thread_handoff_blocked =
                            env.capabilities.thread_handoff_blocked;
                    }
                    if env.capabilities.host_pressure != Some(true) {
                        self.host_pressure = None;
                    }
                }
                let stall_env_id = self.environment.environment_id.clone();
                let stall_label = cfg
                    .environment
                    .as_ref()
                    .map(|e| e.label.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.environment.label.clone());
                self.observe_event_loop_stall(
                    &stall_env_id,
                    &stall_label,
                    cfg.last_event_loop_stall.as_ref(),
                );
                self.scratch_workspace_root = cfg
                    .scratch_workspace_root
                    .filter(|root| !root.trim().is_empty());
                self.new_projects_root = cfg
                    .new_projects_root
                    .filter(|root| !root.trim().is_empty());
                let (base_dir, ghq_layout, offered) =
                    super::add_project::read_add_project_settings(&cfg.settings);
                self.add_project_base_directory = base_dir;
                self.ghq_clone_layout = ghq_layout;
                self.offered_source_control_providers = offered;
                self.default_models = DefaultModels::from_settings(&cfg.settings);
                self.apply_server_settings_json(&cfg.settings);
                self.script_settings = ScriptSettings::from_settings(&cfg.settings);
                if self.db_storage.is_none()
                    && self.environment.capabilities.database_storage == Some(true)
                {
                    self.load_database_storage();
                }
                if !cfg.providers.is_empty() {
                    self.providers = cfg.providers.into();
                    self.apply_fetched_workspace_snapshots();
                    self.sync_usage_quota_streak();
                }
                if !cfg.model_capability_profiles.is_empty() {
                    self.model_capability_profiles = cfg.model_capability_profiles.into();
                }
                if !cfg.available_editors.is_empty() {
                    self.available_editors = cfg.available_editors;
                }
                if let Some(targets) = cfg.remote_open_targets {
                    self.remote_open_targets = targets;
                }
                if let Some(endpoints) = cfg.direct_endpoints {
                    self.direct_endpoints = endpoints.clone();
                    let env_id = self.environment.environment_id.clone();
                    self.handle_direct_endpoints_learned(&env_id, &endpoints);
                }
                self.ensure_active_workspace_snapshot(false);
            }
            ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id,
                instance_id,
                cwd,
                fresh,
                token,
                snapshot,
                failed,
            } => {
                self.handle_workspace_snapshot_refreshed(super::workspace_snapshots::WorkspaceSnapshotReply {
                    environment_id,
                    instance_id,
                    cwd,
                    fresh,
                    token,
                    snapshot: snapshot.map(|s| *s),
                    failed,
                });
            }
            ClientEvent::ScratchProjectResolved { request_id, result } => {
                let focused_env = self.environment.environment_id.clone();
                if self.handle_master_new_work_scratch_resolved(
                    &focused_env,
                    &request_id,
                    result.as_deref().map_err(String::as_str),
                ) {
                    return;
                }
                if self.handle_master_scratch_resolved(
                    &request_id,
                    result.as_deref().map_err(String::as_str),
                ) {
                    return;
                }
                if let Some(pending) = &mut self.pending_scratch
                    && pending.request_id == request_id
                {
                    match result {
                        Ok(id) => pending.project_id = Some(id),
                        Err(message) => {
                            self.close_modals();
                            self.set_error_banner(message);
                        }
                    }
                }
            }
            ClientEvent::ProjectCreated {
                project_id,
                title,
                workspace_root,
                result,
            } => {
                self.add_project.submitting = false;
                match result {
                    Ok(()) => {
                        let for_draft = self.add_project.for_draft_id.take();
                        if self.active_modal == ActiveModal::AddProject {
                            self.active_modal = ActiveModal::None;
                        }
                        if !self.projects.iter().any(|p| p.id == project_id) {
                            let now = now_iso8601_utc();
                            self.projects.push(ProjectShell {
                                id: project_id.clone(),
                                title: title.clone(),
                                workspace_root,
                                created_at: now.clone(),
                                updated_at: now,
                                ..ProjectShell::default()
                            });
                        }
                        self.set_notice_banner(format!("Added project \"{title}\""));
                        self.open_added_project_draft(project_id, for_draft);
                    }
                    Err(err) => self.fail_adding_project(err),
                }
            }
            ClientEvent::SourceControlDiscovered(result) => {
                self.source_control_discovery_loading = false;
                if let Ok(disc) = result {
                    self.source_control_discovery = Some(disc);
                }
            }
            ClientEvent::FilesystemBrowsed { request_id, result } => {
                if request_id != self.add_project.browse_request_id {
                    return;
                }
                self.add_project.browse_loading = false;
                match result {
                    Ok(res) => {
                        self.add_project.browse_parent_path = Some(res.parent_path);
                        self.add_project.browse_entries = res.entries;
                        self.add_project.browse_error = None;
                    }
                    Err(err) => {
                        self.add_project.browse_parent_path = None;
                        self.add_project.browse_entries.clear();
                        self.add_project.browse_error = Some(err);
                    }
                }
            }
            ClientEvent::NewProjectCreated {
                request_id,
                name,
                publish_provider,
                publish_owner,
                result,
            } => {
                if request_id != self.add_project.submit_request_id {
                    return;
                }
                self.add_project.submitting = false;
                match result {
                    Ok(created) => {
                        let for_draft = self.add_project.for_draft_id.take();
                        if self.active_modal == ActiveModal::AddProject {
                            self.active_modal = ActiveModal::None;
                        }
                        if let Some(commit_err) = created.commit_error.as_deref() {
                            self.set_notice_banner(format!(
                                "Created \"{name}\" without a first commit: {commit_err}"
                            ));
                        } else {
                            self.set_notice_banner(format!("Created \"{name}\""));
                        }
                        if !self.projects.iter().any(|p| p.id == created.project_id) {
                            let now = now_iso8601_utc();
                            self.projects.push(ProjectShell {
                                id: created.project_id.clone(),
                                title: name.clone(),
                                workspace_root: created.workspace_root.clone(),
                                created_at: now.clone(),
                                updated_at: now,
                                ..ProjectShell::default()
                            });
                        }
                        if let Some(provider) = publish_provider
                            && let Some(bridge) = self.bridge.as_ref()
                        {
                            let repository = super::add_project::new_project_repository_name(
                                publish_owner.as_deref(),
                                &created.workspace_root,
                            );
                            bridge.send(ClientCommand::PublishSourceControlRepository {
                                cwd: created.workspace_root,
                                provider,
                                repository,
                                visibility: "private".to_owned(),
                            });
                        }
                        self.open_added_project_draft(created.project_id, for_draft);
                    }
                    Err(err) => {
                        if self.active_modal == ActiveModal::AddProject {
                            self.add_project.inline_error = Some(err);
                        } else {
                            self.set_error_banner(err);
                        }
                    }
                }
            }
            ClientEvent::RepositoryPublished { provider, result } => {
                let label = super::add_project::source_control_provider_label(&provider);
                match result {
                    Ok(name_with_owner) => {
                        self.set_notice_banner(format!("Published {name_with_owner} to {label}"));
                    }
                    Err(err) => {
                        self.set_error_banner(format!(
                            "Could not publish to {label}: {err}"
                        ));
                    }
                }
            }
            ClientEvent::RepositoryLookedUp {
                request_id,
                provider,
                result,
            } => {
                if request_id != self.add_project.clone_lookup_request_id {
                    return;
                }
                self.add_project.clone_lookup_loading = false;
                match result {
                    Ok(repo) => {
                        let raw = self.add_project.input.text.trim().to_owned();
                        let remote_url = if !repo.ssh_url.trim().is_empty() {
                            repo.ssh_url.clone()
                        } else {
                            repo.url.clone()
                        };
                        self.enter_clone_destination(provider, raw, Some(repo), remote_url);
                    }
                    Err(err) => {
                        self.add_project.inline_error = Some(err);
                    }
                }
            }
            ClientEvent::ProjectCloneStarted { request_id, result } => {
                if request_id != self.add_project.submit_request_id {
                    return;
                }
                self.add_project.submitting = false;
                match result {
                    Ok(started) => {
                        let for_draft = self.add_project.for_draft_id.take();
                        if self.active_modal == ActiveModal::AddProject {
                            self.active_modal = ActiveModal::None;
                        }
                        if !self.projects.iter().any(|p| p.id == started.project_id) {
                            let now = now_iso8601_utc();
                            self.projects.push(ProjectShell {
                                id: started.project_id.clone(),
                                title: super::add_project::infer_project_title_from_path(
                                    &started.cwd,
                                ),
                                workspace_root: started.cwd.clone(),
                                created_at: now.clone(),
                                updated_at: now,
                                ..ProjectShell::default()
                            });
                        }
                        let label = started
                            .repository
                            .as_ref()
                            .map(|r| r.name_with_owner.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&started.cwd);
                        self.set_notice_banner(format!("Cloning {label}…"));
                        self.open_added_project_draft(started.project_id, for_draft);
                    }
                    Err(err) => self.fail_adding_project(err),
                }
            }
            ClientEvent::HostPressureUpdated(pressure) => {
                self.apply_host_pressure_update(*pressure);
            }
            ClientEvent::HostResourcesLoaded(snapshot) => {
                self.host_resources.record_loaded(snapshot.map(|s| *s));
            }
            ClientEvent::ServerClockOffsetUpdated(offset_ms) => {
                self.server_clock_offset_ms = Some(offset_ms);
                self.last_working_tick_sec = self.adjusted_epoch_ms().div_euclid(1000);
            }
            ClientEvent::ThreadSequenceUpdated {
                thread_id,
                sequence,
            } => {
                // Only advance the incremental resume cursor when a hydrated timeline is present
                // in memory to receive the accompanying live deltas. Advancing `thread_sequences`
                // for an evicted or cached-only thread would cause the next open to skip `/bounded`
                // (or replay from past the cached snapshot), missing messages or rendering blank.
                if self.timelines.contains_key(&thread_id) {
                    self.thread_sequences
                        .entry(thread_id)
                        .and_modify(|cur| *cur = (*cur).max(sequence))
                        .or_insert(sequence);
                } else if !self.cached_thread_pages.contains_key(&thread_id) {
                    self.thread_sequences.remove(&thread_id);
                }
            }
            ClientEvent::ThreadPrefetchFailed(thread_id) => {
                self.in_flight_idle_prefetches.remove(&thread_id);
                let env_id = self.environment.environment_id.clone();
                self.fail_master_waiting_prefetch(&env_id, &thread_id);
            }
            ClientEvent::IdleThreadSnapshotCached {
                environment_id,
                thread_id,
                page,
            } => {
                self.in_flight_idle_prefetches.remove(&thread_id);
                let finished_env = if environment_id.is_empty() {
                    self.environment.environment_id.clone()
                } else {
                    environment_id.clone()
                };
                if !self.connection.is_live()
                    || (!environment_id.is_empty()
                        && self.environment.environment_id != environment_id)
                {
                    self.finish_master_waiting_prefetch(&finished_env, &thread_id);
                    return;
                }
                if let Some(scope) = self.draft_server_key() {
                    crate::storage::upsert_cached_thread_page(
                        &finished_env,
                        &scope,
                        &thread_id,
                        Arc::clone(&page),
                        super::master_feed::now_epoch_ms() as u64,
                    );
                }
                let hub_scan_items = mentions_hub_events(&page.items).then(|| page.items.clone());
                let seq = page.snapshot_sequence;
                let prev_seq = self.thread_sequences.get(&thread_id).copied();
                let is_selected = self.selected_thread.as_deref() == Some(thread_id.as_str());
                let is_open = is_selected || self.is_conversation_open(&thread_id);
                let should_store = self
                    .cached_thread_pages
                    .get(&thread_id)
                    .is_none_or(|cur| seq >= cur.snapshot_sequence);
                if should_store {
                    let was_loading = self.loading_threads.remove(&thread_id);
                    if is_open {
                        let is_empty_timeline = self
                            .timelines
                            .get(&thread_id)
                            .is_none_or(|v| v.is_empty());
                        let is_newer = prev_seq.is_none_or(|cur| seq > cur);
                        if is_empty_timeline || was_loading || is_newer {
                            self.remove_cached_thread_page(&thread_id);
                            let has_items = self.hydrate_cached_page(&thread_id, page);
                            self.thread_sequences
                                .entry(thread_id.clone())
                                .and_modify(|cur| *cur = (*cur).max(seq))
                                .or_insert(seq);
                            self.focused_stale_timelines.remove(&thread_id);
                            self.focused_stale_idle_due.remove(&thread_id);
                            if is_selected {
                                if is_empty_timeline && has_items {
                                    self.restore_thread_scroll(&thread_id);
                                }
                                self.mark_diff_dirty();
                            }
                            self.prefetch_thread_media(&thread_id);
                        } else {
                            self.upsert_projection_meta(
                                &thread_id,
                                page.shell_hint.as_deref().cloned(),
                                page.subagents.clone(),
                            );
                            self.record_thread_takeaway_from_items(
                                &finished_env,
                                &thread_id,
                                &page.items,
                                page.shell_hint.as_deref(),
                            );
                        }
                    } else {
                        self.upsert_projection_meta(
                            &thread_id,
                            page.shell_hint.as_deref().cloned(),
                            page.subagents.clone(),
                        );
                        let needs_waiting_refresh = self
                            .thread_by_id(&thread_id)
                            .is_some_and(|t| {
                                t.is_waiting_on_user()
                                    && t.pending_runtime_request.as_ref().is_some_and(|r| {
                                        !self.timelines.get(&thread_id).is_some_and(|items| {
                                            items.iter().any(|it| match it {
                                                TimelineItem::ApprovalRequest(a) => {
                                                    a.request_id == r.request_id
                                                }
                                                TimelineItem::UserInputRequest {
                                                    request_id,
                                                    ..
                                                } => request_id == &r.request_id,
                                                TimelineItem::SecretRequest(s) => {
                                                    s.id == r.request_id
                                                }
                                                _ => false,
                                            })
                                        })
                                    })
                            });
                        let is_newer = prev_seq.is_none_or(|cur| seq > cur);
                        let not_older = prev_seq.is_none_or(|cur| seq >= cur);
                        if !self.timelines.contains_key(&thread_id) {
                            self.store_cached_thread_page(thread_id.clone(), page);
                            self.thread_sequences
                                .entry(thread_id.clone())
                                .and_modify(|cur| *cur = (*cur).max(seq))
                                .or_insert(seq);
                            if not_older {
                                self.focused_stale_timelines.remove(&thread_id);
                                self.focused_stale_idle_due.remove(&thread_id);
                            }
                        } else if needs_waiting_refresh
                            || is_newer
                            || (not_older && self.focused_stale_timelines.contains(&thread_id))
                        {
                            // Upgrade the off-screen hydrated timeline and its `thread_sequences`
                            // cursor in lockstep (preserving loaded earlier history and optimistic
                            // `local-*` messages) so opening the thread renders fresh messages on
                            // frame 0 without delayed catch-up jumps.
                            self.remove_cached_thread_page(&thread_id);
                            self.hydrate_cached_page(&thread_id, page);
                            self.thread_sequences
                                .entry(thread_id.clone())
                                .and_modify(|cur| *cur = (*cur).max(seq))
                                .or_insert(seq);
                            self.focused_stale_timelines.remove(&thread_id);
                            self.focused_stale_idle_due.remove(&thread_id);
                        } else {
                            // Equal or older snapshot for an already-hydrated off-screen thread:
                            // keep `timelines` and `thread_sequences` intact, just refresh takeaway.
                            self.record_thread_takeaway_from_items(
                                &finished_env,
                                &thread_id,
                                &page.items,
                                page.shell_hint.as_deref(),
                            );
                        }
                    }
                } else {
                    self.record_thread_takeaway_from_items(
                        &finished_env,
                        &thread_id,
                        &page.items,
                        page.shell_hint.as_deref(),
                    );
                }
                self.finish_master_waiting_prefetch(&finished_env, &thread_id);
                if let Some(scan_items) = hub_scan_items {
                    let _ = self.scan_thread_hub_events_in_slice(
                        &finished_env,
                        &thread_id,
                        &scan_items,
                        true,
                    );
                }
            }
            ClientEvent::RecapActivity { environment_id, thread_id, activity } => {
                if self.environment.environment_id == environment_id && self.connection.is_live() {
                    self.recent_activity.record(&environment_id, &thread_id, activity);
                }
            }
            ClientEvent::ShellLoaded(mut snap) => {
                let prev_active_ids: HashSet<String> = self
                    .threads
                    .iter()
                    .filter(|t| t.is_working_or_waiting())
                    .map(|t| t.id.clone())
                    .collect();
                let mut newly_done: Vec<(String, bool)> = Vec::new();
                let now_ts = now_iso8601_utc();
                for t in &mut snap.threads {
                    let was_active = prev_active_ids.contains(&t.id);
                    if self.reconcile_thread_runtime_update(t, was_active, false, Some(&now_ts)) {
                        newly_done.push((t.id.clone(), t.is_side_chat()));
                    }
                    self.clear_pending_worktree_if_resolved(t);
                }
                let prev_shells: HashMap<String, ThreadShell> = if !self.timelines.is_empty()
                    || !self.cached_thread_pages.is_empty()
                {
                    self.threads
                        .iter()
                        .filter(|t| {
                            self.timelines.contains_key(&t.id)
                                || self.cached_thread_pages.contains_key(&t.id)
                        })
                        .map(|t| (t.id.clone(), t.clone()))
                        .collect()
                } else {
                    HashMap::new()
                };
                let merged_threads = super::other_servers::merge_shell_threads(
                    &self.threads,
                    snap.threads,
                    &mut self.draft_threads,
                    &self.in_flight_launches,
                );
                self.projects = snap.projects.into();
                self.threads = merged_threads.into();
                if !self.timelines.is_empty() || !self.cached_thread_pages.is_empty() {
                    let updated_shells: Vec<ThreadShell> = self
                        .threads
                        .iter()
                        .filter(|t| {
                            self.timelines.contains_key(&t.id)
                                || self.cached_thread_pages.contains_key(&t.id)
                        })
                        .cloned()
                        .collect();
                    for next in &updated_shells {
                        self.note_focused_shell_timeline_staleness(prev_shells.get(&next.id), next);
                    }
                }
                self.reconcile_threads_with_live_prs();
                for (tid, is_side) in newly_done {
                    self.finish_run(tid, is_side);
                }
                if !snap.archived_threads.is_empty() {
                    self.archived_threads = snap.archived_threads.into();
                }
                self.older_settled = snap.older_settled;
                self.older_settled_loading = false;
                self.older_settled_exhausted = false;
                self.older_settled_error = None;
                self.older_settled_cursor = None;
                self.older_settled_cursor_scope = None;
                if self.palette_thread_search_query().is_some() {
                    self.palette_thread_search_last_dispatched.clear();
                    self.sync_palette_thread_search();
                }
                self.threads.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                let still_exists = self
                    .selected_thread
                    .as_deref()
                    .is_some_and(|id| self.all_threads_iter().any(|t| t.id == id && t.is_listed()));
                if !still_exists {
                    let non_master: Vec<_> = self
                        .threads
                        .iter()
                        .filter(|t| !self.is_master_thread(&t.id))
                        .cloned()
                        .collect();
                    self.selected_thread = pick_initial_thread(&non_master)
                        .map(|t| t.id.clone())
                        .or_else(|| pick_initial_thread(&self.threads).map(|t| t.id.clone()));
                    self.show_kept_draft();
                }
                if let Some(pending) = self.pending_open_thread.take()
                    && pending.server == self.environment.environment_id
                {
                    self.open_resolved_thread_in_current_env(pending.thread_id, false);
                }
                self.make_queued_changes(true);
                if self.server_tracks_visits() {
                    self.follow_all_read_states();
                } else if self.on_threads_page()
                    && let Some(sel_id) = self.selected_thread.clone()
                {
                    self.mark_thread_visited(&sel_id);
                }
                self.sync_right_panel_pane();
                // If the user opened a thread or Side Chat while hydrated from the warm cache
                // before `Connected` / `ShellLoaded` arrived, make sure both fetch live now.
                if self.connection.is_live() {
                    self.subscribe_missing_visible_timelines(true);
                    self.sync_prompt_suggestion_subscription();
                }
                self.last_working_tick_sec = self.adjusted_epoch_ms().div_euclid(1000);
                self.mark_diff_dirty();
                self.persist_warm_cache();
                self.pin_home_master_env_if_unset();
                let cur_env_id = self.environment.environment_id.clone();
                self.seed_master_stream_for_env(&cur_env_id);
                self.detect_and_prefetch_idle_threads();
                self.prewarm_top_inbox_threads();
                self.note_thread_news(None, Instant::now());
                self.sync_dock_badge();
                self.ensure_active_workspace_snapshot(false);
                self.refresh_active_thread_linked_prs(Instant::now());
                self.on_recap_shell_loaded(jiff::Zoned::now());
                self.try_complete_pending_added_project();
                self.pending_title_regenerations.retain(|tid, _| {
                    self.threads
                        .iter()
                        .any(|t| t.id == *tid && t.is_regenerating_title())
                });
            }
            ClientEvent::ShellSynchronized => {
                self.make_queued_changes(false);
            }
            ClientEvent::ThreadChangeFinished { command_id, result } => {
                self.thread_change_finished(&command_id, result);
            }
            ClientEvent::ProjectsEnriched(enriched) => {
                for project in enriched {
                    if let Some(slot) = self.projects.iter_mut().find(|p| p.id == project.id) {
                        *slot = project;
                    }
                }
            }
            ClientEvent::ArchivedThreadsLoaded(mut archived) => {
                archived.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                self.archived_threads = archived.into();
            }
            ClientEvent::OlderSettledThreadsLoaded { threads, exhausted } => {
                if !self.older_settled_loading {
                    return;
                }
                self.older_settled_loading = false;
                self.older_settled_error = None;
                let same_scope = self.older_settled_cursor_scope == self.scoped_project_id;
                if same_scope {
                    if let Some(last) = threads.last()
                        && let Some(sat) = last.settled_at.as_deref()
                    {
                        self.older_settled_cursor = Some((sat.to_owned(), Some(last.id.clone())));
                    }
                    if exhausted {
                        self.older_settled_exhausted = true;
                    }
                }
                let existing: HashSet<String> =
                    self.threads.iter().map(|t| t.id.clone()).collect();
                let mut added = false;
                for thr in threads {
                    if !existing.contains(&thr.id) {
                        self.threads.push(thr);
                        added = true;
                    }
                }
                if added {
                    self.threads.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                }
            }
            ClientEvent::OlderSettledThreadsFailed(err) => {
                if !self.older_settled_loading {
                    return;
                }
                self.older_settled_loading = false;
                self.older_settled_error = Some(self.humanize_server_error(&err));
            }
            ClientEvent::ThreadInFindResult {
                request_id,
                thread_id,
                query,
                result,
            } => {
                self.apply_thread_find_result(request_id, &thread_id, &query, result);
            }
            ClientEvent::ProjectUpdated(project) => {
                upsert_by(&mut self.projects, *project, |a, b| a.id == b.id);
                self.try_complete_pending_added_project();
            }
            ClientEvent::ProjectRemoved(project_id) => {
                self.projects.retain(|p| p.id != project_id);
            }
            ClientEvent::ThreadUpdated(thread) => {
                let mut thread = *thread;
                let tid = thread.id.clone();
                self.draft_threads.remove(&tid);
                let launch_in_flight = self.in_flight_launches.contains_key(&tid);
                let mut prev_branch: Option<Box<str>> = None;
                let mut prev_completed_at: Option<Box<str>> = None;
                let mut prev_shell_for_stale: Option<ThreadShell> = None;
                let was_active = if let Some(prev) = self.threads.iter().find(|t| t.id == tid) {
                    prev_branch = prev.branch.clone();
                    prev_completed_at = prev.latest_run_completed_at.clone();
                    if !self.is_conversation_open(&tid)
                        && (self.timelines.contains_key(&tid)
                            || self.cached_thread_pages.contains_key(&tid))
                    {
                        prev_shell_for_stale = Some(prev.clone());
                    }
                    if launch_in_flight {
                        // Preserve optimistic PR link / fork lineage while `launchThread` and its
                        // follow-up `thread.pull-request.link` RPC are still in flight.
                        if thread.pull_requests.is_empty() && !prev.pull_requests.is_empty() {
                            thread.pull_requests = prev.pull_requests.clone();
                        }
                        if thread.lineage.is_none() && prev.lineage.is_some() {
                            thread.lineage = prev.lineage.clone();
                        }
                    }
                    preserve_merged_pr_links(&prev.pull_requests, &mut thread.pull_requests);
                    prev.is_working_or_waiting()
                } else {
                    false
                };
                self.apply_known_merged_prs_to_links(&mut thread.pull_requests);
                self.propagate_merged_thread_pr_links(&thread.pull_requests);
                let stale_completed =
                    was_active && thread.latest_run_completed_at == prev_completed_at;
                let now_done = self.reconcile_thread_runtime_update(
                    &mut thread,
                    was_active,
                    stale_completed,
                    None,
                );
                self.clear_pending_worktree_if_resolved(&thread);
                let new_branch = thread.branch.clone();
                let is_side = thread.is_side_chat();
                self.note_focused_shell_timeline_staleness(prev_shell_for_stale.as_ref(), &thread);
                if thread.is_archived() {
                    self.threads.retain(|t| t.id != thread.id);
                    upsert_front_by(&mut self.archived_threads, thread, |a, b| a.id == b.id);
                } else {
                    self.archived_threads.retain(|t| t.id != thread.id);
                    upsert_front_by(&mut self.threads, thread, |a, b| a.id == b.id);
                }
                self.sync_selected_branch_rename(
                    &tid,
                    prev_branch.as_deref(),
                    new_branch.as_deref(),
                );
                self.finalize_thread_update(tid, now_done, is_side);
            }
            ClientEvent::ThreadPatched { thread_id, patch } => {
                let mut now_done = false;
                let mut is_side = false;
                let mut prev_branch: Option<Box<str>> = None;
                let mut new_branch: Option<Box<str>> = None;
                if let Some(idx) = self.threads.iter().position(|t| t.id == thread_id) {
                    let mut slot = std::mem::take(&mut self.threads[idx]);
                    let prev_shell_for_stale = (!self.is_conversation_open(&thread_id)
                        && (self.timelines.contains_key(&thread_id)
                            || self.cached_thread_pages.contains_key(&thread_id)))
                    .then(|| slot.clone());
                    prev_branch = slot.branch.clone();
                    let prev_prs = patch
                        .get("pullRequests")
                        .is_some()
                        .then(|| slot.pull_requests.clone());
                    let was_active = slot.is_working_or_waiting();
                    slot.apply_patch(&patch);
                    if let Some(prev_prs) = prev_prs {
                        preserve_merged_pr_links(&prev_prs, &mut slot.pull_requests);
                        self.apply_known_merged_prs_to_links(&mut slot.pull_requests);
                        self.propagate_merged_thread_pr_links(&slot.pull_requests);
                    }
                    let patch_omitted_completed = patch
                        .get("latestRunCompletedAt")
                        .and_then(|v| v.as_str())
                        .is_none();
                    now_done = self.reconcile_thread_runtime_update(
                        &mut slot,
                        was_active,
                        patch_omitted_completed,
                        None,
                    );
                    self.clear_pending_worktree_if_resolved(&slot);
                    new_branch = slot.branch.clone();
                    is_side = slot.is_side_chat();
                    let updated_for_stale = prev_shell_for_stale.is_some().then(|| slot.clone());
                    self.threads[idx] = slot;
                    if let Some(updated) = updated_for_stale.as_ref() {
                        self.note_focused_shell_timeline_staleness(
                            prev_shell_for_stale.as_ref(),
                            updated,
                        );
                    }
                } else if let Some(slot) = self
                    .archived_threads
                    .iter_mut()
                    .find(|t| t.id == thread_id)
                {
                    let prev_prs = patch
                        .get("pullRequests")
                        .is_some()
                        .then(|| slot.pull_requests.clone());
                    slot.apply_patch(&patch);
                    if let Some(prev_prs) = prev_prs {
                        preserve_merged_pr_links(&prev_prs, &mut slot.pull_requests);
                    }
                }
                self.sync_selected_branch_rename(
                    &thread_id,
                    prev_branch.as_deref(),
                    new_branch.as_deref(),
                );
                if let Some(outcome) = patch
                    .get("lastTitleRegeneration")
                    .and_then(|v| {
                        serde_json::from_value::<crate::protocol::LastThreadTitleRegeneration>(
                            v.clone(),
                        )
                        .ok()
                    })
                {
                    self.reconcile_title_regeneration_outcome(&thread_id, &outcome);
                }
                self.finalize_thread_update(thread_id, now_done, is_side);
            }
            ClientEvent::ThreadRemoved(thread_id) => {
                self.remove_cached_thread_page(&thread_id);
                self.in_flight_idle_prefetches.remove(&thread_id);
                self.focused_stale_timelines.remove(&thread_id);
                self.focused_stale_idle_due.remove(&thread_id);
                self.clear_draft_thread_meta(&thread_id);
                self.forked_worktree_pending.remove(&thread_id);
                self.in_flight_launches.remove(&thread_id);
                self.failed_launch_drafts.remove(&thread_id);
                self.pending_worktree_base.remove(&thread_id);
                self.pending_title_regenerations.remove(&thread_id);
                self.optimistic_running_threads.remove(&thread_id);
                self.pr_quick_fix_threads.retain(|_, tid| tid != &thread_id);
                let mem_before = self.persisted.pr_thread_memory.len();
                self.persisted
                    .pr_thread_memory
                    .retain(|_, tid| tid != &thread_id);
                if self.persisted.pr_thread_memory.len() != mem_before {
                    self.save_persisted();
                }
                self.threads.retain(|t| t.id != thread_id);
                self.archived_threads.retain(|t| t.id != thread_id);
                self.timelines.remove(&thread_id);
                self.timeline_lru.retain(|id| id != &thread_id);
                self.timeline_run_ids.remove(&thread_id);
                self.thread_subagents.remove(&thread_id);
                self.thread_history.remove(&thread_id);
                self.queued_runs.remove(&thread_id);
                self.active_run_ids.remove(&thread_id);
                self.worktree_setups.remove(&thread_id);
                self.thread_sequences.remove(&thread_id);
                self.background_side_sub_threads.remove(&thread_id);
                self.loading_threads.remove(&thread_id);
                self.seen_thread_runs.remove(&thread_id);
                self.run_stops.remove(&thread_id);
                self.force_stopping.remove(&thread_id);
                self.observed_completed_at.remove(&thread_id);
                self.thread_completed_unseen.remove(&thread_id);
                self.right_panel_by_thread.remove(&thread_id);
                self.guest_share_urls.remove(&thread_id);
                self.item_details.forget_thread(&thread_id);
                self.thread_scroll_positions.borrow_mut().remove(&thread_id);
                self.composer_citation_drafts.remove(&thread_id);
                self.fresh_session_armed_threads.remove(&thread_id);
                self.browser.forget_thread(&thread_id);
                self.terminals.forget_thread(&thread_id);
                self.custom.forget_thread(&thread_id);
                self.prune_answer_drafts(&thread_id);
                let env_id = self.environment.environment_id.clone();
                self.master_feed.forget_thread(&env_id, &thread_id);
                self.runtime_requests
                    .sending
                    .retain(|key, _| key.thread_id != thread_id);
                self.returned_messages.remove(&thread_id);
                self.thread_diffs.remove(&thread_id);
                self.thread_diff_order.retain(|id| id != &thread_id);
                self.composer_drafts.popouts.remove(&thread_id);
                self.popout_composers.remove(&thread_id);
                self.forget_side_chat(&thread_id);
                self.forget_master_thread_if_removed(&thread_id);
                self.sync_right_panel_pane();
                if self.selected_thread.as_deref() == Some(thread_id.as_str()) {
                    self.leave_removed_thread();
                }
                self.composer_drafts.remove(&thread_id);
            }
            ClientEvent::ThreadLaunched(tid) => {
                self.clear_draft_thread_meta(&tid);
                self.in_flight_launches.remove(&tid);
                if self
                    .threads
                    .iter()
                    .find(|t| t.id == tid)
                    .is_some_and(|t| !t.is_working_or_waiting())
                    && self.optimistic_running_threads.contains_key(&tid)
                {
                    // Refresh grace timer after `launchThread` returns so a slow worktree setup
                    // doesn't drop `Working…` before the turn-running WS update arrives.
                    self.optimistic_running_threads
                        .insert(tid.clone(), Instant::now());
                }
                if self.background_launched_threads.remove(&tid) {
                    if !self.keeps_side_thread_subscription(&tid)
                        && self.selected_thread.as_deref() != Some(tid.as_str())
                    {
                        self.background_side_sub_threads.insert(tid);
                    }
                    return;
                }
                let already_selected = self.selected_thread.as_deref() == Some(tid.as_str());
                if !already_selected {
                    let prev_nav = self.current_nav_entry();
                    // Save outgoing thread's draft before moving to the newly created thread.
                    self.stow_composer();
                    self.selected_thread = Some(tid.clone());
                    self.open_composer(&tid);
                    self.active_tab = WorkspaceTab::Chat;
                    self.thread_filter = ThreadFilter::Active;
                    self.record_nav_transition(prev_nav, super::NavEntry::Thread(tid.clone()));
                    self.sync_right_panel_pane();
                }
                if let Some(pr) = self.pending_thread_pr_link.take() {
                    self.apply_pr_link_to_thread(&tid, pr);
                }
                if let Some(prefill) = self.pending_composer_prefill.take() {
                    self.prefill_composer(prefill);
                }
                self.sync_worktree_setup_subscription(&tid);
                self.sync_prompt_suggestion_subscription();
                self.request_focus_composer();
            }
            ClientEvent::ThreadLaunchFailed { thread_id, error } => {
                if let Some(tid) = thread_id {
                    self.background_launched_threads.remove(&tid);
                    self.background_side_sub_threads.remove(&tid);
                    self.pending_worktree_base.remove(&tid);
                    self.optimistic_running_threads.remove(&tid);
                    if let Some(thr) = self.threads.iter_mut().find(|t| t.id == tid) {
                        thr.clear_optimistic_runtime_status();
                    }
                    if let Some(items) = self.timelines.get_mut(&tid) {
                        items.retain(|it| !it.id().starts_with("local-"));
                    }
                    if let Some(launch) = self.in_flight_launches.remove(&tid) {
                        if launch.draft.composer == crate::client::ComposerKind::Master {
                            self.cleanup_failed_master_launch(&tid);
                            self.give_back_message(&tid, launch.draft, error);
                            return;
                        }
                        if let Some((previous, optimistic)) = launch.restore_title
                            && let Some(thr) = self.threads.iter_mut().find(|t| t.id == tid)
                            && thr.title == optimistic
                        {
                            thr.title = previous;
                        }
                        if launch.was_draft {
                            self.draft_threads.insert(tid.clone());
                            self.draft_thread_worktree
                                .insert(tid.clone(), launch.use_worktree);
                        } else if launch.was_forked_worktree {
                            self.forked_worktree_pending.insert(tid.clone());
                        }
                        if let Some(base_ref) = launch.worktree_base_ref {
                            self.draft_thread_base_ref.insert(tid.clone(), base_ref);
                        }
                        if let Some(pr) = launch.link_pr {
                            self.draft_thread_pr_links.insert(tid.clone(), pr);
                        }
                        self.give_back_message(&tid, launch.draft, error);
                        return;
                    } else if self
                        .timelines
                        .get(&tid)
                        .is_some_and(|v| v.is_empty())
                    {
                        self.draft_threads.insert(tid);
                    }
                }
                self.set_error_banner(error);
            }
            ClientEvent::ThreadTitleRegenerationFailed {
                thread_id,
                command_id,
                error,
            } => {
                if self
                    .pending_title_regenerations
                    .get(&thread_id)
                    .is_some_and(|id| id == &command_id)
                {
                    self.pending_title_regenerations.remove(&thread_id);
                }
                if let Some(thr) = self.thread_by_id_mut(&thread_id)
                    && thr
                        .title_regeneration
                        .as_ref()
                        .is_some_and(|r| r.request_id == command_id)
                {
                    thr.title_regeneration = None;
                }
                self.set_error_banner(error);
            }
            ClientEvent::ThreadTitleRegenerationOutcome { thread_id, outcome } => {
                self.reconcile_title_regeneration_outcome(&thread_id, &outcome);
            }
            ClientEvent::MessageDispatchFailed {
                thread_id,
                message_id,
                draft,
                error,
            } => {
                self.optimistic_running_threads.remove(&thread_id);
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id)
                    && thr.status == "starting"
                {
                    thr.clear_optimistic_runtime_status();
                }
                let local_id = format!("local-{message_id}");
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    items.retain(|it| it.id() != local_id);
                    let arrived = items.iter().any(|it| {
                        matches!(it, TimelineItem::UserMessage { message_id: id, .. } if *id == message_id)
                    });
                    if arrived {
                        // Only the server's answer was lost.
                        return;
                    }
                }
                if let Some(queue) = self.queued_runs.get_mut(&thread_id) {
                    let pending_id = format!("pending-{message_id}");
                    queue.retain(|q| q.run_id != pending_id);
                }
                self.give_back_message(&thread_id, *draft, error);
            }
            ClientEvent::QueuedRunEditFailed {
                thread_id,
                previous,
                draft,
                error,
            } => {
                if let Some(entry) = self
                    .queued_runs
                    .get_mut(&thread_id)
                    .and_then(|queue| queue.iter_mut().find(|q| q.run_id == previous.run_id))
                {
                    *entry = *previous;
                }
                self.give_back_message(&thread_id, *draft, error);
            }
            ClientEvent::QueueChangeFailed {
                thread_id,
                change,
                error,
            } => {
                if let Some(run) = (*change).into_run() {
                    self.put_queued_run_back(&thread_id, run);
                }
                self.set_error_banner(error);
            }
            ClientEvent::BackgroundWorkRefusal { thread_id } => {
                if self.error_banner.is_some() {
                    self.error_banner_stop_thread = Some(thread_id);
                }
            }
            ClientEvent::ThreadForked {
                source_thread_id,
                target_thread_id,
                select_after,
                for_pr,
                worktree_on_first_send,
                prefill,
            } => {
                if worktree_on_first_send {
                    self.forked_worktree_pending.insert(target_thread_id.clone());
                }
                if !self.threads.iter().any(|t| t.id == target_thread_id)
                    && let Some(parent) = self.thread_by_id(&source_thread_id).cloned()
                {
                    let mut forked = parent.clone();
                    forked.id = target_thread_id.clone();
                    forked.status = "idle".to_owned();
                    forked.pinned_at = None;
                    forked.settled_at = None;
                    forked.updated_at = now_iso8601_utc();
                    forked.lineage = Some(Box::new(crate::protocol::ThreadLineage::fork_of(&parent)));
                    self.threads.insert(0, forked);
                }
                if let Some(pr) = for_pr {
                    let pr = *pr;
                    self.record_pr_quick_fix_thread(&pr, &target_thread_id);
                    self.apply_pr_link_local_only(&target_thread_id, pr);
                }
                if select_after {
                    self.thread_filter = ThreadFilter::Active;
                    self.select_thread(target_thread_id);
                    if let Some(prompt) = prefill {
                        self.prefill_composer(prompt);
                    }
                    self.request_focus_composer();
                } else {
                    self.set_notice_banner("Forked thread");
                }
            }
            ClientEvent::ThreadForkFailed {
                source_thread_id,
                for_pr,
                prefill,
                error,
            } => {
                if let Some(prompt) = prefill {
                    let fallback_title = for_pr
                        .as_ref()
                        .map(|pr| {
                            format!(
                                "PR #{}: {}",
                                pr.number,
                                pr.title.as_deref().unwrap_or("Review")
                            )
                        })
                        .unwrap_or_else(|| "PR review".to_owned());
                    self.start_worktree_draft_in_parent_group(
                        &source_thread_id,
                        fallback_title,
                        prompt,
                        for_pr.map(|b| *b),
                    );
                } else {
                    self.set_error_banner(error);
                }
            }
            ClientEvent::SideChatReady {
                source_thread_id,
                side_thread_id,
                title,
            } => {
                self.side_chat_fork_pending = false;
                self.open_right_panel_side_chat(
                    &source_thread_id,
                    side_thread_id.clone(),
                    title,
                    true,
                );
                if let Some(pr) = self.pending_side_chat_pr_link.take() {
                    self.apply_pr_link_to_thread(&side_thread_id, pr);
                }
                if let Some(prefill) = self.pending_side_chat_prefill.take() {
                    self.prefill_side_chat_composer(&side_thread_id, prefill);
                }
            }
            ClientEvent::SideChatFailed {
                source_thread_id,
                prompt,
                error,
            } => {
                self.side_chat_fork_pending = false;
                self.pending_side_chat_prefill = None;
                self.pending_side_chat_pr_link = None;
                if let Some(prompt) = prompt {
                    let draft =
                        MessageDraft::text_only(ComposerKind::Main, format!("/side {prompt}"));
                    self.give_back_message(&source_thread_id, draft, error);
                } else {
                    self.set_error_banner(error);
                }
            }
            ClientEvent::ThreadQueuedRunsUpdated {
                thread_id,
                queued_runs,
                active_run_id,
            } => {
                if queued_runs.is_empty() {
                    self.queued_runs.remove(&thread_id);
                } else {
                    self.queued_runs.insert(thread_id.clone(), queued_runs);
                }
                if let Some(rid) = active_run_id {
                    self.active_run_ids.insert(thread_id, rid);
                } else {
                    self.active_run_ids.remove(&thread_id);
                }
            }
            ClientEvent::ThreadRunStopsLoaded { thread_id, stops } => {
                self.set_run_stops(&thread_id, stops);
            }
            ClientEvent::ThreadRunStopChanged { thread_id, change } => {
                self.run_stops.entry(thread_id).or_default().apply(change);
            }
            ClientEvent::ForceStopFinished { thread_id, result } => {
                self.force_stop_finished(&thread_id, result);
            }
            ClientEvent::SteeredMessagesDetected { ids } => {
                self.steered_message_ids.extend(ids);
            }
            ClientEvent::WorktreeSetupUpdated {
                thread_id,
                snapshot,
            } => {
                if let Some(ref snap) = snapshot {
                    let wt_ready = snap
                        .worktree_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty());
                    let branch_ready = snap
                        .branch
                        .as_deref()
                        .map(str::trim)
                        .filter(|b| !b.is_empty());
                    if let Some(wt) = wt_ready {
                        if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                            if thr
                                .worktree_path
                                .as_deref()
                                .is_none_or(|p| p.trim().is_empty())
                            {
                                thr.worktree_path = Some(Box::<str>::from(wt));
                            }
                            if let Some(b) = branch_ready
                                && thr.branch.as_deref().is_none_or(|cur| cur.trim().is_empty())
                            {
                                thr.branch = Some(Box::<str>::from(b));
                            }
                        }
                        self.pending_worktree_base.remove(&thread_id);
                    }
                }
                match snapshot {
                    Some(snap) if matches!(snap.phase.as_str(), "running" | "failed") => {
                        if snap
                            .worktree_path
                            .as_deref()
                            .is_none_or(|p| p.trim().is_empty())
                            && let Some(base) = snap
                                .base_ref
                                .as_deref()
                                .map(str::trim)
                                .filter(|b| !b.is_empty())
                        {
                            self.pending_worktree_base
                                .entry(thread_id.clone())
                                .or_insert_with(|| base.to_owned());
                        }
                        self.worktree_setups.insert(thread_id, *snap);
                    }
                    _ => {
                        self.worktree_setups.remove(&thread_id);
                        self.pending_worktree_base.remove(&thread_id);
                        self.failed_launch_drafts.remove(&thread_id);
                    }
                }
            }
            ClientEvent::PromptSuggestionUpdated {
                thread_id,
                suggestion,
            } => match suggestion {
                Some(sug) if !sug.text.trim().is_empty() => {
                    self.prompt_suggestions.insert(thread_id, sug);
                }
                _ => {
                    self.prompt_suggestions.remove(&thread_id);
                }
            },
            ClientEvent::PromptSuggestionStreamEnded { thread_id } => {
                if self.prompt_suggestion_subscribed_thread.as_deref() == Some(thread_id.as_str())
                {
                    self.prompt_suggestion_subscribed_thread = None;
                }
            }
            ClientEvent::ThreadProjectionMeta {
                thread_id,
                shell,
                subagents,
            } => {
                self.upsert_projection_meta(&thread_id, shell.map(|b| *b), subagents);
            }
            ClientEvent::ThreadSubagentUpdated {
                thread_id,
                subagent,
            } => {
                let sub = *subagent;
                if let Some(cid) = sub.child_thread_id.as_deref() {
                    self.sync_subagent_child_shell(cid, &sub);
                }
                let list = self.thread_subagents.entry(thread_id.clone()).or_default();
                if let Some(slot) = list.iter_mut().find(|existing| existing.id == sub.id) {
                    let mut merged = sub.clone();
                    if merged.prompt.as_deref().is_none_or(str::is_empty) {
                        merged.prompt = slot.prompt.clone();
                    }
                    if merged.result.as_deref().is_none_or(str::is_empty) {
                        merged.result = slot.result.clone();
                    }
                    if merged.started_at.as_deref().is_none_or(str::is_empty) {
                        merged.started_at = slot.started_at.clone();
                    }
                    if merged.title.as_deref().is_none_or(str::is_empty) {
                        merged.title = slot.title.clone();
                    }
                    if merged.driver.is_none() {
                        merged.driver = slot.driver.clone();
                    }
                    if merged.provider_instance_id.is_none() {
                        merged.provider_instance_id = slot.provider_instance_id.clone();
                    }
                    if merged.child_thread_id.is_none() {
                        merged.child_thread_id = slot.child_thread_id.clone();
                    }
                    *slot = merged;
                } else {
                    list.push(sub);
                }
                let subs_snapshot = list.clone();
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    crate::protocol::reconcile_subagent_items(items, &subs_snapshot);
                }
                self.last_working_tick_sec = self.adjusted_epoch_ms().div_euclid(1000);
            }
            ClientEvent::ThreadRootNodeUpdated {
                thread_id,
                status,
                started_at,
                completed_at,
            } => {
                if let Some(slot) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    apply_root_node_status(
                        slot,
                        &status,
                        started_at.as_deref(),
                        completed_at.as_deref(),
                    );
                }
                self.last_working_tick_sec = self.adjusted_epoch_ms().div_euclid(1000);
            }
            ClientEvent::ThreadTimelineLoaded {
                thread_id,
                items,
                run_ids,
                history_cursor,
                has_more_history,
                snapshot_sequence,
            } => {
                self.loading_threads.remove(&thread_id);
                self.focused_stale_timelines.remove(&thread_id);
                self.focused_stale_idle_due.remove(&thread_id);
                let was_empty = self
                    .timelines
                    .get(&thread_id)
                    .is_none_or(|v| v.is_empty());
                let has_items = self.apply_timeline_snapshot(
                    &thread_id,
                    items,
                    run_ids,
                    history_cursor,
                    has_more_history,
                );
                if let Some(seq) = snapshot_sequence
                    && self.timelines.contains_key(&thread_id)
                {
                    self.thread_sequences
                        .entry(thread_id.clone())
                        .and_modify(|cur| *cur = (*cur).max(seq))
                        .or_insert(seq);
                }
                if self.selected_thread.as_deref() == Some(thread_id.as_str()) {
                    if was_empty && has_items {
                        self.restore_thread_scroll(&thread_id);
                    }
                    self.mark_diff_dirty();
                }
                if self.is_conversation_open(&thread_id) {
                    self.prefetch_thread_media(&thread_id);
                    self.ensure_scheduled_tasks_for_timeline(&thread_id);
                }
                let env_id = self.environment.environment_id.clone();
                let _ = self.scan_thread_hub_events_in_env(&env_id, &thread_id, false);
            }
            ClientEvent::ThreadHistoryPageLoaded {
                thread_id,
                items: page_items,
                run_ids,
                next_cursor,
                has_more_history,
            } => {
                let is_active = self.selected_thread.as_deref() == Some(thread_id.as_str());
                let prev_had_header = self
                    .thread_history
                    .get(&thread_id)
                    .is_some_and(|h| h.has_more || h.loading || h.error.is_some());
                let first_existing_user_pos = self
                    .timelines
                    .get(&thread_id)
                    .and_then(|ex| {
                        ex.iter()
                            .position(|it| matches!(it, TimelineItem::UserMessage { .. }))
                    });
                let had_leading_orphan = self
                    .timelines
                    .get(&thread_id)
                    .is_some_and(|ex| !ex.is_empty() && first_existing_user_pos != Some(0));
                let (orphan_len, orphan_est_h, orphan_prefix_h, first_orphan_item_key) =
                    if had_leading_orphan
                        && let Some(ex) = self.timelines.get(&thread_id)
                    {
                        let end = first_existing_user_pos.unwrap_or(ex.len());
                        let orphan_slice = &ex[..end];
                        let target_idx = orphan_slice
                            .iter()
                            .position(|it| !it.is_work_item())
                            .unwrap_or(0);
                        let est_h = crate::ui::timeline::estimate_timeline_slice_height(
                            self,
                            orphan_slice,
                            720.0,
                            false,
                        );
                        let prefix_h = if target_idx > 0 {
                            crate::ui::timeline::estimate_timeline_slice_height(
                                self,
                                &orphan_slice[..target_idx],
                                720.0,
                                false,
                            ) + crate::ui::timeline::message_gap(self)
                        } else {
                            0.0
                        };
                        let key = orphan_slice
                            .get(target_idx)
                            .map(|it| format!("item/{}", it.id()));
                        (orphan_slice.len(), est_h, prefix_h, key)
                    } else {
                        (0, 0.0, 0.0, None)
                    };
                let saved_orphan_rel_top = if is_active && had_leading_orphan {
                    self.thread_scroll_positions
                        .borrow()
                        .get(&thread_id)
                        .and_then(|saved| {
                            saved
                                .anchors
                                .iter()
                                .find(|a| a.key == "timeline-orphan-lead")
                                .map(|a| a.viewport_relative_start() as f32)
                                .or_else(|| {
                                    (saved.offset_y > 1.0).then_some(
                                        20.0 + if prev_had_header { 56.0 } else { 0.0 }
                                            - saved.offset_y,
                                    )
                                })
                        })
                } else {
                    None
                };
                let existing = self.timelines.entry(thread_id.clone()).or_default();
                let visible_turn_anchor = if is_active {
                    existing
                        .iter()
                        .find(|it| {
                            matches!(it, TimelineItem::UserMessage { .. })
                                && self.minimap_visible_turns.contains(it.id())
                        })
                        .map(|it| format!("turn/{}", it.id()))
                } else {
                    None
                };
                let first_existing_turn_anchor = first_existing_user_pos
                    .and_then(|pos| existing.get(pos))
                    .map(|it| format!("turn/{}", it.id()));

                let existing_ids: HashSet<String> =
                    existing.iter().map(|it| it.id().to_owned()).collect();
                let mut prepended: Vec<TimelineItem> = page_items
                    .into_iter()
                    .filter(|it| !existing_ids.contains(it.id()))
                    .collect();
                let added_count = prepended.len();
                let added_any = added_count > 0;
                // If an earlier page introduces a UserMessage, its last UserMessage adopts any
                // leading orphan items (`OrphanLead`) into `turn/{adopter_id}`.
                let orphan_adopter_turn_key = if had_leading_orphan {
                    prepended
                        .iter()
                        .rev()
                        .find(|it| matches!(it, TimelineItem::UserMessage { .. }))
                        .map(|it| format!("turn/{}", it.id()))
                } else {
                    None
                };
                let next_has_more = has_more_history && next_cursor.is_some();
                let header_removed = prev_had_header && !next_has_more;
                if added_any {
                    prepended.append(existing);
                    *existing = prepended.into();
                }
                if is_active && (added_any || header_removed) {
                    self.pending_scroll_to_bottom = false;
                    self.pending_scroll_to_bottom_instant = false;
                    self.pending_restore_scroll = None;
                    *self.scroll_bottom_glide_guard.borrow_mut() = None;
                    if let Some(anchor) = visible_turn_anchor {
                        // A mounted UserMessage turn is currently on screen -> lock it pixel-exact.
                        self.pending_keep_on_screen = Some(anchor);
                        self.pending_instant_commit = true;
                    } else if had_leading_orphan {
                        if let Some(anchor) = first_existing_turn_anchor.as_ref()
                            && orphan_len <= 16
                            && orphan_est_h <= 1800.0
                        {
                            // Short/medium leading orphan prefix: the first existing turn is still
                            // mounted in overscan, so `keep_on_screen` locks the orphan prefix at
                            // 0.0 px drift in a single frame even when it gets adopted.
                            self.pending_keep_on_screen = Some(anchor.clone());
                            self.pending_instant_commit = true;
                        } else if let Some(adopter_turn) = orphan_adopter_turn_key {
                            // Leading orphan tail with 0 UserMessages, >16 items, or tall items
                            // that pushed the next turn out of overscan. Anchor the first orphan
                            // item inside `adopter_turn` at its prior viewport-relative position
                            // (single-jump `"turn/{adopter}/item/{orphan}"`), preserving reading
                            // position deep inside the orphan slice without jumping to top.
                            let target_at = saved_orphan_rel_top
                                .map(|rel| rel + orphan_prefix_h)
                                .unwrap_or(24.0);
                            self.pending_keep_on_screen = None;
                            self.pending_scroll_to_subkey = None;
                            if let Some(orphan_item) = first_orphan_item_key {
                                self.pending_scroll_to_key =
                                    Some((format!("{adopter_turn}/{orphan_item}"), target_at));
                            } else {
                                self.pending_scroll_to_key = Some((adopter_turn, target_at));
                            }
                            self.pending_instant_commit = true;
                        } else if let Some(orphan_item) = first_orphan_item_key {
                            // Pure orphan prepend (no UserMessage yet): `OrphanLead` stays mounted.
                            self.pending_keep_on_screen = Some(orphan_item);
                            self.pending_instant_commit = true;
                        } else if let Some(anchor) = first_existing_turn_anchor {
                            self.pending_keep_on_screen = Some(anchor);
                            self.pending_instant_commit = true;
                        }
                    } else if let Some(anchor) = first_existing_turn_anchor {
                        self.pending_keep_on_screen = Some(anchor);
                        self.pending_instant_commit = true;
                    }
                }
                self.timeline_run_ids
                    .entry(thread_id.clone())
                    .or_default()
                    .extend(run_ids);
                let prev_loaded = self
                    .thread_history
                    .get(&thread_id)
                    .map_or(0, |h| h.loaded_earlier_pages);
                self.thread_history.insert(
                    thread_id.clone(),
                    ThreadHistoryState {
                        has_more: next_has_more,
                        cursor: next_cursor,
                        loading: false,
                        error: None,
                        loaded_earlier_pages: prev_loaded + usize::from(added_any),
                    },
                );
                if added_any && self.is_conversation_open(&thread_id) {
                    self.prefetch_media_in_range(&thread_id, 0..added_count);
                    self.ensure_scheduled_tasks_for_timeline(&thread_id);
                }
                if is_active {
                    self.continue_pending_thread_find_history();
                }
            }
            ClientEvent::ThreadHistoryPageFailed { thread_id, error } => {
                if let Some(state) = self.thread_history.get_mut(&thread_id) {
                    state.loading = false;
                    state.error = Some(error);
                }
            }
            ClientEvent::ThreadSearchResults {
                query,
                origin: crate::client::ThreadSearchOrigin::Sidebar,
                matches,
                threads,
            } => {
                if self.search.text.trim() != query.trim() {
                    return;
                }
                self.thread_search_last_dispatched = query.trim().to_owned();
                self.thread_search_pending = false;
                self.thread_search_error = None;
                self.thread_search_matches.clear();
                for m in matches {
                    self.thread_search_matches.insert(m.thread_id.clone(), m);
                }
                self.thread_search_extra_threads = threads;
            }
            ClientEvent::ThreadSearchResults {
                query,
                origin: crate::client::ThreadSearchOrigin::Palette,
                matches,
                threads,
            } => {
                if self.palette_thread_search_query().as_deref() != Some(query.trim()) {
                    return;
                }
                self.palette_thread_search_last_dispatched = query.trim().to_owned();
                self.palette_thread_search_pending = false;
                self.palette_thread_search_error = None;
                self.palette_thread_search_matches.clear();
                for m in matches {
                    self.palette_thread_search_matches.insert(m.thread_id.clone(), m);
                }
                self.palette_thread_search_extra_threads = threads;
            }
            ClientEvent::ThreadSearchFailed {
                query,
                origin: crate::client::ThreadSearchOrigin::Sidebar,
            } => {
                if self.search.text.trim() == query.trim() {
                    self.thread_search_pending = false;
                    self.thread_search_error = Some("Couldn’t search messages.".to_owned());
                }
            }
            ClientEvent::ThreadSearchFailed {
                query,
                origin: crate::client::ThreadSearchOrigin::Palette,
            } => {
                if self.palette_thread_search_query().as_deref() == Some(query.trim()) {
                    self.palette_thread_search_pending = false;
                    self.palette_thread_search_error =
                        Some("Couldn’t search older threads and messages.".to_owned());
                }
            }
            ClientEvent::ThreadItemUpserted {
                thread_id,
                item,
                run_id,
            } => {
                let mut item = *item;
                let question = matches!(item, TimelineItem::UserInputRequest { .. });
                let secret = matches!(item, TimelineItem::SecretRequest(_));
                let user_msg = matches!(item, TimelineItem::UserMessage { .. });
                let compaction = matches!(item, TimelineItem::Compaction { .. });
                let edits_file = matches!(item, TimelineItem::FileChange(_));
                let ended_command = matches!(
                    &item,
                    TimelineItem::CommandExecution(cmd) if !cmd.running
                )
                .then(|| item.id().to_owned());
                let may_have_media = match &item {
                    TimelineItem::HtmlArtifact { .. } => true,
                    TimelineItem::ToolCall { viewed_image_path, .. } => viewed_image_path.is_some(),
                    TimelineItem::UserMessage { text, attachments, .. } => {
                        attachments.iter().any(|a| a.is_image()) || text.contains("![")
                    }
                    TimelineItem::AssistantMessage { text, .. } => text.contains("!["),
                    _ => false,
                };
                let may_have_hub_event = matches!(
                    &item,
                    TimelineItem::AssistantMessage {
                        streaming: false,
                        text,
                        ..
                    } if crate::hub_events::mentions_hub_event(text)
                );
                let updates_takeaway = matches!(
                    &item,
                    TimelineItem::AssistantMessage { streaming: false, .. }
                        | TimelineItem::ProposedPlan { streaming: false, .. }
                );
                // Never fabricate a partial timeline from an incremental live delta when the
                // thread isn't hydrated in memory (e.g. a trailing empty checkpoint arriving over
                // a background side stream right after eviction): doing so poisons `timelines` so
                // reopening skips `/bounded` and can render a blank conversation.
                if !self.timelines.contains_key(&thread_id) {
                    if !self.cached_thread_pages.contains_key(&thread_id) {
                        self.thread_sequences.remove(&thread_id);
                    }
                    if question || secret {
                        self.prune_answer_drafts(&thread_id);
                    }
                    if let Some(item_id) = ended_command {
                        self.command_ended(&item_id);
                    }
                    if updates_takeaway || may_have_hub_event {
                        let env_id = self.environment.environment_id.clone();
                        let single = std::slice::from_ref(&item);
                        if updates_takeaway {
                            self.record_thread_takeaway_from_items(&env_id, &thread_id, single, None);
                        }
                        if may_have_hub_event {
                            let _ = self.scan_thread_hub_events_in_slice(&env_id, &thread_id, single, true);
                        }
                    }
                    return;
                }
                if let Some(rid) = run_id {
                    self.timeline_run_ids
                        .entry(thread_id.clone())
                        .or_default()
                        .insert(item.id().to_owned(), rid);
                }
                if matches!(item, TimelineItem::Subagent(_))
                    && let Some(subs) = self.thread_subagents.get(&thread_id)
                {
                    crate::protocol::reconcile_subagent_items(std::slice::from_mut(&mut item), subs);
                }
                let item_id_for_media = may_have_media.then(|| item.id().to_owned());
                let Some(items) = self.timelines.get_mut(&thread_id) else {
                    return;
                };
                if let TimelineItem::UserMessage {
                    id: incoming_id,
                    message_id,
                    text,
                    automation,
                    ..
                } = &mut item
                {
                    if automation.is_none() {
                        *automation = items.iter().find_map(|existing| match existing {
                            TimelineItem::UserMessage {
                                id,
                                message_id: existing_mid,
                                automation: Some(prev),
                                ..
                            } if id == incoming_id
                                || (!message_id.is_empty() && existing_mid == message_id) =>
                            {
                                Some(prev.clone())
                            }
                            _ => None,
                        });
                    }
                    let incoming_id = incoming_id.clone();
                    let message_id = message_id.clone();
                    let text = text.clone();
                    items.retain(|existing| {
                        !matches!(
                            existing,
                            TimelineItem::UserMessage {
                                id,
                                message_id: existing_mid,
                                text: existing_text,
                                ..
                            } if (*id != incoming_id && !message_id.is_empty() && *existing_mid == message_id)
                                || (id.starts_with("local-")
                                    && (*existing_mid == message_id || *existing_text == text))
                        )
                    });
                }
                upsert_by(items, item, |a, b| a.id() == b.id());
                if question || user_msg {
                    crate::protocol::collapse_answered_question_echo_messages(items);
                }
                if compaction || user_msg {
                    let empty_runs = HashMap::new();
                    let run_map = self.timeline_run_ids.get(&thread_id).unwrap_or(&empty_runs);
                    crate::protocol::normalize_compaction_items(items, run_map);
                }
                if question || secret {
                    self.prune_answer_drafts(&thread_id);
                }
                if let Some(item_id) = ended_command {
                    self.command_ended(&item_id);
                }
                if edits_file
                    && self.selected_thread.as_deref() == Some(thread_id.as_str())
                    && self.is_diff_visible()
                {
                    self.refresh_active_diff();
                }
                if user_msg && self.is_conversation_open(&thread_id) {
                    self.ensure_scheduled_tasks_for_timeline(&thread_id);
                }
                if let Some(mid) = item_id_for_media
                    && self.is_conversation_open(&thread_id)
                    && let Some(idx) = self
                        .timelines
                        .get(&thread_id)
                        .and_then(|tl| tl.iter().rposition(|it| it.id() == mid))
                {
                    self.prefetch_media_in_range(&thread_id, idx..idx + 1);
                }
                if updates_takeaway {
                    let env_id = self.environment.environment_id.clone();
                    self.record_thread_takeaway_from_env_slice(&env_id, &thread_id);
                }
                if may_have_hub_event {
                    let env_id = self.environment.environment_id.clone();
                    let _ = self.scan_thread_hub_events_in_env(&env_id, &thread_id, true);
                }
            }
            ClientEvent::ThreadItemRemoved {
                thread_id,
                item_id,
                message_id,
            } => {
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    items.retain(|existing| {
                        if !item_id.is_empty() && existing.id() == item_id {
                            return false;
                        }
                        if let Some(mid) = message_id.as_deref()
                            && matches!(
                                existing,
                                TimelineItem::UserMessage { message_id: emid, .. }
                                    | TimelineItem::AssistantMessage { message_id: emid, .. }
                                    if emid == mid
                            )
                        {
                            return false;
                        }
                        true
                    });
                }
                if let Some(map) = self.timeline_run_ids.get_mut(&thread_id) {
                    map.remove(&item_id);
                }
                let env_id = self.environment.environment_id.clone();
                self.refresh_thread_takeaway_after_mutation(&env_id, &thread_id);
                self.prune_answer_drafts(&thread_id);
            }
            ClientEvent::ThreadRunRemoved {
                thread_id,
                run_id,
                user_message_id,
            } => {
                let run_map = self.timeline_run_ids.get(&thread_id);
                let mut removed_ids: Vec<String> = Vec::new();
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    items.retain(|existing| {
                        let matches_run = !run_id.is_empty()
                            && run_map
                                .and_then(|m| m.get(existing.id()))
                                .is_some_and(|rid| rid == &run_id);
                        let matches_user_msg = user_message_id.as_deref().is_some_and(|mid| {
                            matches!(
                                existing,
                                TimelineItem::UserMessage { message_id, .. } if message_id == mid
                            )
                        });
                        if matches_run || matches_user_msg {
                            removed_ids.push(existing.id().to_owned());
                            false
                        } else {
                            true
                        }
                    });
                }
                if let Some(map) = self.timeline_run_ids.get_mut(&thread_id) {
                    for id in removed_ids {
                        map.remove(&id);
                    }
                }
                let env_id = self.environment.environment_id.clone();
                self.refresh_thread_takeaway_after_mutation(&env_id, &thread_id);
            }
            ClientEvent::ThreadMessageTextUpdated {
                thread_id,
                message_id,
                text,
                scheduled_task_id,
            } => {
                let mut saw_automation_task = false;
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    for existing in items.iter_mut() {
                        if let TimelineItem::UserMessage {
                            id,
                            message_id: mid,
                            text: existing_text,
                            automation,
                            ..
                        } = existing
                            && mid == &message_id
                        {
                            let (resolved_text, resolved_auto) =
                                crate::protocol::resolve_automation_prompt(
                                    mid,
                                    id,
                                    text.clone(),
                                    None,
                                    scheduled_task_id.clone(),
                                );
                            *existing_text = resolved_text;
                            if let Some(auto) = resolved_auto {
                                if auto.scheduled_task_id.is_some() {
                                    saw_automation_task = true;
                                }
                                *automation = Some(auto);
                            }
                        }
                    }
                }
                if saw_automation_task && self.is_conversation_open(&thread_id) {
                    self.ensure_scheduled_tasks_for_timeline(&thread_id);
                }
            }
            ClientEvent::ThreadCheckpointCaptured {
                thread_id,
                checkpoint_id,
                turn_count,
            } => {
                let mut updated = false;
                if let Some(items) = self.timelines.get_mut(&thread_id) {
                    for item in items.iter_mut() {
                        if let TimelineItem::Checkpoint {
                            checkpoint_id: cid,
                            turn_count: tc,
                            ..
                        } = item
                            && cid == &checkpoint_id
                            && *tc != turn_count
                        {
                            *tc = turn_count;
                            updated = true;
                        }
                    }
                }
                if updated && self.selected_thread.as_deref() == Some(thread_id.as_str()) {
                    self.mark_diff_dirty();
                }
            }
            ClientEvent::ThreadTextDelta {
                thread_id,
                target,
                id,
                mirror_item_id,
                chunk,
                done,
            } => {
                let maybe_completed_image = done || (target == "message" && chunk.contains(')'));
                let Some(items) = self.timelines.get_mut(&thread_id) else {
                    if !self.cached_thread_pages.contains_key(&thread_id) {
                        self.thread_sequences.remove(&thread_id);
                    }
                    return;
                };
                let lookup_id = mirror_item_id.as_deref().unwrap_or(id.as_str());
                let found_idx = items.iter().rposition(|it| {
                    it.id() == lookup_id
                        || matches!(it, TimelineItem::AssistantMessage { message_id, .. } if message_id == &id)
                });
                let touched_idx = if let Some(idx) = found_idx {
                    items.mutate_at(idx, |existing| match existing {
                        TimelineItem::AssistantMessage { text, streaming, .. }
                        | TimelineItem::Reasoning { text, streaming, .. }
                        | TimelineItem::ProposedPlan {
                            markdown: text,
                            streaming,
                            ..
                        } => {
                            text.push_str(&chunk);
                            if done {
                                *streaming = false;
                            }
                        }
                        _ => {}
                    });
                    Some(idx)
                } else if target == "message" && !chunk.is_empty() {
                    let idx = items.len();
                    items.push(TimelineItem::AssistantMessage {
                        id: lookup_id.to_owned(),
                        message_id: id,
                        text: chunk,
                        streaming: !done,
                        timestamp: "streaming".to_owned(),
                        meta: None,
                    });
                    Some(idx)
                } else {
                    None
                };
                if maybe_completed_image
                    && self.is_conversation_open(&thread_id)
                    && let Some(idx) = touched_idx
                {
                    self.prefetch_media_in_range(&thread_id, idx..idx + 1);
                }
                if done && (target == "message" || target == "plan") {
                    let env_id = self.environment.environment_id.clone();
                    self.record_thread_takeaway_from_env_slice(&env_id, &thread_id);
                    if target == "message" {
                        let _ = self.scan_thread_hub_events_in_env(&env_id, &thread_id, true);
                    }
                }
            }
            ClientEvent::CommandOutputArrived { item_id, frame } => {
                self.command_output_arrived(&item_id, frame);
            }
            ClientEvent::CommandOutputFailed { item_id, error } => {
                self.item_detail_failed(&item_id, error);
            }
            ClientEvent::TurnItemLoaded { item_id, result } => {
                self.turn_item_loaded(&item_id, result.map(|opt| opt.map(|d| *d)));
            }
            ClientEvent::ScopedDiffFinished { thread_id, scope, result } => {
                self.finish_scoped_diff(&thread_id, scope, result);
            }
            ClientEvent::BranchCommitsFinished { cwd, result } => {
                self.finish_diff_commits(&cwd, result);
            }
            ClientEvent::ThreadDiffLoaded { thread_id, diff } => {
                let open = self.selected_thread.as_ref() == Some(&thread_id) && self.diff_scope == DiffScope::All;
                let same = self.thread_diffs.get(&thread_id) == Some(&diff);
                self.cache_thread_diff(thread_id, diff);
                if open {
                    self.finish_refresh_spin(RefreshTarget::Diff);
                    if !same || diff_view_is_empty(self) {
                        self.mark_diff_dirty();
                    }
                    let load = std::mem::take(&mut self.diff_load);
                    if load == (DiffLoad::Loading { again: true }) && self.is_diff_visible() {
                        self.refresh_active_diff();
                    }
                }
            }
            ClientEvent::ThreadDiffFailed { thread_id, error } => {
                if self.selected_thread.as_ref() == Some(&thread_id) && self.diff_scope == DiffScope::All {
                    self.finish_refresh_spin(RefreshTarget::Diff);
                    self.diff_load = DiffLoad::Failed(error);
                }
            }
            ClientEvent::ProjectEntriesLoaded {
                cwd,
                directory_path,
                entries,
            } => {
                if let Some(dir) = directory_path {
                    self.file_tree.listing_loaded(&cwd, &dir, entries);
                } else {
                    let focused_env = self.environment.environment_id.clone();
                    if self.active_workspace_cwd().as_deref() == Some(cwd.as_str()) {
                        self.file_entries = entries;
                        self.file_index_requested = None;
                        self.file_entries_cwd = Some(cwd.clone());
                        self.master_feed
                            .new_work
                            .file_index_requested
                            .remove(&(super::master_feed::norm_env_id(&focused_env), cwd));
                        self.refresh_terminal_link();
                        if self.is_master_new_work_active() {
                            self.master_feed.bump();
                        }
                    } else {
                        self.record_new_work_file_entries_for_env(&focused_env, &cwd, entries);
                    }
                }
                if !self.file_tree.is_loading() {
                    self.finish_refresh_spin(RefreshTarget::Files);
                }
            }
            ClientEvent::ProjectIndexFailed { cwd } => {
                if self.file_index_requested.as_ref() == Some(&cwd) {
                    self.file_index_requested = None;
                }
                let focused_env = self.environment.environment_id.clone();
                self.handle_new_work_file_index_failed_for_env(&focused_env, &cwd);
            }
            ClientEvent::ProjectEntriesFound { cwd, query, result } => {
                self.file_names_found(&cwd, query, result);
            }
            ClientEvent::ProjectFolderFailed { cwd, directory_path } => {
                self.file_tree.listing_failed(&cwd, &directory_path);
                if !self.file_tree.is_loading() {
                    self.finish_refresh_spin(RefreshTarget::Files);
                }
            }
            ClientEvent::ProjectFileLoaded {
                cwd,
                relative_path,
                contents,
                truncated,
                read_only,
            } => {
                // The user has closed the file since, or left its workspace.
                if self.selected_file.is_none()
                    || self.selected_file_cwd.as_deref() != Some(cwd.as_str())
                {
                    return;
                }
                if let Some((ref mut pending_path, _)) = self.pending_file_scroll_line
                    && self.selected_file.as_deref() == Some(pending_path.as_str())
                {
                    *pending_path = relative_path.clone();
                }
                self.close_files_find();
                self.set_file_edit_aside();
                self.selected_file = Some(relative_path);
                self.file_editor = TextEdit::new("");
                self.selected_file_contents = Rc::from(contents);
                self.selected_file_loading = false;
                self.selected_file_error = None;
                self.selected_file_truncated = truncated;
                self.selected_file_read_only = read_only;
                self.resume_unsaved_file();
            }
            ClientEvent::ProjectFileLoadFailed {
                cwd,
                relative_path,
                error,
            } => {
                if self.selected_file.as_deref() == Some(relative_path.as_str())
                    && self.selected_file_cwd.as_deref() == Some(cwd.as_str())
                {
                    self.selected_file_loading = false;
                    self.selected_file_error = Some(error);
                    self.pending_file_scroll_line = None;
                }
            }
            ClientEvent::ProjectFileSaved(save) => self.finish_file_save(save),
            ClientEvent::ProjectFileSaveFailed { save, failure } => {
                self.fail_file_save(save, failure);
            }
            ClientEvent::ProjectSearchLoaded { cwd, query, matches } => {
                if self.file_search_query.text.trim() == query
                    && self.active_workspace_cwd().as_deref() == Some(cwd.as_str())
                {
                    self.file_search_matches = matches;
                    self.file_search_done = Some(query);
                }
            }
            ClientEvent::VcsStatusLoaded { cwd, status } => {
                self.finish_refresh_spin(RefreshTarget::Vcs);
                self.seed_project_default_branch_from_status(&cwd, &status);
                if self.active_workspace_cwd().as_deref() == Some(cwd.as_str()) {
                    // A folder that turns out to be no repository has no patch to show.
                    let rebuild = !status.is_repo && self.diff_state.files().is_empty();
                    self.vcs_status = Some(*status);
                    self.vcs_error = None;
                    if rebuild {
                        self.mark_diff_dirty();
                    }
                }
            }
            ClientEvent::VcsStatusFailed { cwd, error } => {
                if self.active_workspace_cwd().as_deref() == Some(cwd.as_str()) {
                    self.vcs_status = None;
                    self.vcs_error = Some(error);
                }
            }
            ClientEvent::VcsActionFinished { cwd, result } => {
                self.finish_vcs_action(&cwd, result);
            }
            ClientEvent::VcsRefsLoaded { cwd, refs } => {
                self.remember_project_default_branch_from_refs(&cwd, &refs);
                let focused_env = self.environment.environment_id.clone();
                self.record_vcs_refs_for_env(&focused_env, &cwd, &refs);
                if self.active_workspace_cwd().as_deref() == Some(cwd.as_str()) {
                    self.vcs_refs = refs;
                }
            }
            ClientEvent::AttachmentUploadReady {
                local_id,
                attachment_id,
            } => {
                let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
                if self
                    .master_feed
                    .attachment_envs
                    .get(&local_id)
                    .is_some_and(|owner| owner != &focused_env)
                {
                    return;
                }
                let Some(att) = self.draft_attachment_mut(&local_id)
                    .filter(|a| a.status == ComposerAttachmentStatus::Uploading)
                else {
                    return;
                };
                att.status = ComposerAttachmentStatus::Ready(attachment_id.clone());
                if !att.is_image() {
                    att.raw_bytes = None;
                }
                self.hide_attachment_tooltips(&local_id);
                if local_id.starts_with("annotated-") {
                    self.set_notice_banner("Saved annotated screenshot");
                }
                if let Some(img) = self.attachment_previews.get(&local_id).cloned() {
                    self.cache_attachment_preview(attachment_id.clone(), img);
                }
                if let Some(raw) = self.attachment_raw_bytes.get(&local_id).cloned() {
                    self.cache_attachment_raw_bytes(attachment_id.clone(), raw);
                }
            }
            ClientEvent::AttachmentUploadFailed { local_id, error } => {
                let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
                if self
                    .master_feed
                    .attachment_envs
                    .get(&local_id)
                    .is_some_and(|owner| owner != &focused_env)
                {
                    return;
                }
                if let Some(att) = self.draft_attachment_mut(&local_id)
                    && att.status == ComposerAttachmentStatus::Uploading
                {
                    att.status = ComposerAttachmentStatus::Failed(error.clone());
                    self.set_error_banner(format!("Attachment upload failed: {error}"));
                }
            }
            ClientEvent::AssetImageLoaded { cache_key, bytes } => {
                if !bytes.is_empty() {
                    let max_pt = if cache_key.starts_with("file-img:") {
                        1440.0
                    } else if cache_key.starts_with("media:") {
                        960.0
                    } else {
                        360.0
                    };
                    let bytes: Arc<[u8]> = Arc::from(bytes);
                    let img = self.image_cache.load_scaled(Arc::clone(&bytes), max_pt, 2.0);
                    self.cache_attachment_preview(cache_key.clone(), img);
                    self.cache_attachment_raw_bytes(cache_key.clone(), bytes);
                    if self.selected_file_image_key.as_deref() == Some(cache_key.as_str()) {
                        self.selected_file_loading = false;
                        self.selected_file_error = None;
                    }
                }
            }
            ClientEvent::AssetImageFailed { cache_key, error } => {
                self.requested_asset_previews.remove(&cache_key);
                if self.selected_file_image_key.as_deref() == Some(cache_key.as_str()) {
                    self.selected_file_loading = false;
                    self.selected_file_error = Some(error);
                }
            }
            ClientEvent::AssetHtmlLoaded {
                attachment_id,
                html,
            } => {
                self.requested_html_artifacts.remove(&attachment_id);
                let is_dark = self.is_dark_theme();
                let waker = self.window_waker.clone();
                let view = self
                    .html_views
                    .entry(attachment_id.clone())
                    .or_insert_with(|| InlineHtmlView::new("HTML Artifact".to_owned(), 420.0));
                view.load_html(html, is_dark, waker.clone());
                if !view.is_native_mounted()
                    && let Some(wake) = waker
                {
                    wake();
                }
                self.touch_and_prune_html_views(&attachment_id);
            }
            ClientEvent::AssetHtmlFailed {
                attachment_id,
                error,
            } => {
                self.requested_html_artifacts.remove(&attachment_id);
                let view = self
                    .html_views
                    .entry(attachment_id.clone())
                    .or_insert_with(|| InlineHtmlView::new("HTML Artifact".to_owned(), 220.0));
                view.set_error(error);
                self.touch_and_prune_html_views(&attachment_id);
            }
            ClientEvent::TerminalCleared { thread_id, terminal_id } => {
                if self.shows_terminal_of(&thread_id, &terminal_id) {
                    self.terminal_vt.reset();
                    self.refresh_terminal_link();
                }
            }
            ClientEvent::TerminalSnapshot {
                cwd,
                thread_id,
                terminal_id,
                history,
                status,
            } => {
                if self.shows_terminal_of(&thread_id, &terminal_id) {
                    self.terminal_vt.sync_theme(self.is_dark_theme());
                    self.terminal_vt.reset();
                    // Queries in the history were answered when they were first printed.
                    self.terminal_vt.feed(history.as_bytes());
                    self.terminal_status = status;
                    self.terminal_cwd = Some(cwd);
                    if let Some(cmd) = self.pending_terminal_command.take() {
                        self.write_terminal_command(cmd);
                    }
                }
            }
            ClientEvent::TerminalOutput {
                thread_id,
                terminal_id,
                data,
            } => {
                if self.shows_terminal_of(&thread_id, &terminal_id) {
                    self.terminal_feed_and_reply(data.as_bytes());
                    if !self.terminal_has_ended() {
                        self.terminal_status = "running".to_owned();
                    }
                }
            }
            ClientEvent::TerminalStatus {
                thread_id,
                terminal_id,
                status,
            } => {
                if self.shows_terminal_of(&thread_id, &terminal_id) {
                    let exited = status.eq_ignore_ascii_case("exited");
                    self.terminal_status = status;
                    if exited {
                        self.confirm_end_terminal = None;
                        self.terminal_generation = self.terminal_generation.wrapping_add(1);
                    }
                    if self.terminal_has_ended() {
                        self.pending_terminal_command = None;
                        self.terminal_cwd = None;
                    }
                }
            }
            ClientEvent::TerminalsListed(news) => self.terminals_listed(news),
            ClientEvent::AuthAccessSnapshotLoaded(snap) => {
                self.auth_access = snap;
            }
            ClientEvent::AuthClientUpserted(client) => {
                upsert_front_by(&mut self.auth_access.client_sessions, *client, |a, b| {
                    a.session_id == b.session_id
                });
            }
            ClientEvent::AuthClientRemoved(session_id) => {
                self.auth_access
                    .client_sessions
                    .retain(|c| c.session_id != session_id);
            }
            ClientEvent::AuthPairingLinkUpserted(link) => {
                upsert_front_by(&mut self.auth_access.pairing_links, *link, |a, b| {
                    a.id == b.id
                });
            }
            ClientEvent::AuthPairingLinkRemoved(id) => {
                self.auth_access.pairing_links.retain(|l| l.id != id);
            }
            ClientEvent::PairingCodeCreated(res) => {
                self.last_created_pairing = Some(res);
                self.set_notice_banner("One-time pairing code generated");
            }
            ClientEvent::PeerLinksLoaded(links) => {
                self.peer_links = links;
                self.peer_links_loading = false;
                self.peer_links_error = None;
            }
            ClientEvent::PeerLinksFailed(err) => {
                self.peer_links_loading = false;
                self.peer_links_error = Some(err);
            }
            ClientEvent::PeerLinkCreated { request_id, result } => {
                let env_id = self.environment.environment_id.clone();
                self.handle_peer_link_created(&env_id, request_id, result);
            }
            ClientEvent::PeerLinkRemoved {
                environment_id,
                result,
            } => {
                let env_id = self.environment.environment_id.clone();
                self.handle_peer_link_removed(&env_id, environment_id, result);
            }
            ClientEvent::PeerLinkPairingCodeMinted { request_id, result } => {
                let env_id = self.environment.environment_id.clone();
                self.handle_peer_link_code_minted(&env_id, request_id, result);
            }
            ClientEvent::GuestShareCreated { thread_id, result } => {
                self.finish_guest_share_created(thread_id, result);
            }
            ClientEvent::GuestShareClosed { thread_id, result } => {
                self.finish_guest_share_closed(&thread_id, result);
            }
            ClientEvent::GuestSharesLoaded(result) => {
                self.guest_shares_loading = false;
                match result {
                    Ok(shares) => {
                        self.guest_shares = shares;
                        self.guest_shares_error = None;
                    }
                    Err(err) => {
                        self.guest_shares_error = Some(self.humanize_server_error(&err));
                    }
                }
            }
            ClientEvent::ThreadWorkspaceMoved {
                thread_id,
                destination_label,
                result,
            } => {
                self.finish_thread_workspace_moved(&thread_id, &destination_label, result);
            }
            ClientEvent::ThreadHandoffOptionsLoaded { thread_id, result } => {
                self.finish_thread_handoff_options(&thread_id, result);
            }
            ClientEvent::ThreadHandoffStarted { thread_id, result } => {
                self.finish_thread_handoff_started(&thread_id, result);
            }
            ClientEvent::ThreadHandoffCancelled { thread_id, result } => {
                self.finish_thread_handoff_cancelled(&thread_id, result);
            }
            ClientEvent::ThreadHandoffAdopted { thread_id, result } => {
                self.finish_thread_handoff_adopted(&thread_id, result);
            }
            ClientEvent::ServerSettingsUpdated { result } => {
                self.finish_server_settings_updated(result);
            }
            ClientEvent::ProviderUpdateFinished {
                instance_id,
                result,
            } => {
                self.finish_provider_update(&instance_id, result);
            }
            ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result,
            } => {
                self.finish_provider_auth_state(&instance_id, result);
            }
            ClientEvent::ServerReleaseChecked { spec, result } => {
                self.finish_server_release_checked(&spec, result);
            }
            ClientEvent::ServerSelfUpdateStarted { result } => {
                self.finish_server_self_update(result);
            }
            ClientEvent::StorageCleanupFinished(result) => {
                self.finish_storage_cleanup(result);
            }
            ClientEvent::DatabaseStorageLoaded(result) => {
                self.finish_database_storage_loaded(result);
            }
            ClientEvent::DatabaseSpaceReclaimed(result) => {
                self.finish_database_reclaim(result);
            }
            ClientEvent::AgentToolsLoaded { thread_id, result } => {
                self.finish_agent_tools_loaded(&thread_id, result);
            }
            ClientEvent::ThreadToolOverridesUpdated { thread_id, result } => {
                self.finish_thread_tool_overrides_updated(&thread_id, result);
            }
            ClientEvent::PullRequestsLoaded {
                result: res,
                merge,
                refresh_epoch,
                next_page,
            } => {
                let now = Instant::now();
                self.prs_loaded_once = true;
                let keep_rate_limit = refresh_epoch > 0
                    && refresh_epoch == self.pr_refresh_epoch
                    && self
                        .pr_refresh_error
                        .as_deref()
                        .is_some_and(super::pr_follow::is_rate_limit_error);
                if !keep_rate_limit {
                    self.clear_pr_rate_limit(None);
                }
                for entry in &res.entries {
                    self.pr_follow.note_pr_fresh(&entry.key(), now);
                }
                if !res.viewers.is_empty() {
                    for (host, viewer) in res.viewers {
                        self.pr_viewers.insert(host, viewer);
                    }
                }
                let follow_next = next_page.filter(|_| {
                    refresh_epoch == 0 || refresh_epoch == self.pr_refresh_epoch
                });
                if follow_next.is_some()
                    && refresh_epoch > 0
                    && refresh_epoch == self.pr_refresh_epoch
                {
                    self.pr_refresh_expected_batches =
                        self.pr_refresh_expected_batches.saturating_add(1);
                }
                let in_active_epoch =
                    refresh_epoch > 0 && refresh_epoch == self.pr_refresh_epoch;
                if in_active_epoch {
                    if res.truncated && follow_next.is_none() {
                        self.pr_refresh_incomplete = true;
                    }
                    for proj_err in &res.errors {
                        let pid = proj_err.project_id.trim();
                        if pid.is_empty() {
                            self.pr_refresh_incomplete = true;
                        } else {
                            self.pr_refresh_errored_projects.insert(pid.to_owned());
                        }
                    }
                }
                let known_merged_in_threads =
                    collect_merged_thread_pr_keys(&self.threads, &self.archived_threads);
                let mut synced_entries: Vec<PullRequestEntry> = Vec::new();
                let sync_views = self.active_pr_view.is_some() || !self.cached_pr_views.is_empty();
                if !merge && refresh_epoch == 0 {
                    let prior_entries = std::mem::take(&mut self.pull_requests);
                    let mut deduped = Vec::with_capacity(res.entries.len());
                    let mut seen: HashSet<(String, u64, String)> = HashSet::new();
                    for mut incoming in res.entries {
                        let key = (
                            incoming.repository.to_ascii_lowercase(),
                            incoming.number,
                            incoming.project_id.clone(),
                        );
                        if seen.insert(key) {
                            let existing = prior_entries.iter().find(|e| is_same_listing(e, &incoming));
                            self.reconcile_incoming_pr_list_entry(
                                existing,
                                &known_merged_in_threads,
                                &mut incoming,
                            );
                            sync_pr_entry_to_threads(
                                &mut self.threads,
                                &mut self.archived_threads,
                                &incoming,
                            );
                            if sync_views {
                                synced_entries.push(incoming.clone());
                            }
                            deduped.push(incoming);
                        }
                    }
                    self.pull_requests = deduped.into();
                } else {
                    // Never wipe existing PRs on the first partial batch of a multi-state refresh;
                    // upsert each batch smoothly in-place and prune stale items only once all
                    // batches in this epoch have arrived.
                    for mut incoming in res.entries {
                        if in_active_epoch {
                            self.pr_refresh_seen_keys.insert((
                                incoming.repository.to_ascii_lowercase(),
                                incoming.number,
                            ));
                        }
                        let existing_idx = self.pull_requests.iter().position(|e| is_same_listing(e, &incoming));
                        let existing_clone = existing_idx.map(|i| self.pull_requests[i].clone());
                        self.reconcile_incoming_pr_list_entry(
                            existing_clone.as_ref(),
                            &known_merged_in_threads,
                            &mut incoming,
                        );
                        sync_pr_entry_to_threads(
                            &mut self.threads,
                            &mut self.archived_threads,
                            &incoming,
                        );
                        if sync_views {
                            synced_entries.push(incoming.clone());
                        }
                        if let Some(idx) = existing_idx {
                            self.pull_requests[idx] = incoming;
                        } else {
                            self.pull_requests.push(incoming);
                        }
                    }
                    self.settle_pr_batch(refresh_epoch);
                }
                for entry in &synced_entries {
                    let entry_key = entry.key();
                    self.sync_pr_entry_to_view(None, &entry_key, entry);
                }
                if let Some(next) = follow_next {
                    self.send_live(*next);
                }
                self.pull_requests.sort_by(newest_first);
                if !self.focused_pull_requests_loading() {
                    self.persist_warm_cache();
                    let env_id = self.environment.environment_id.clone();
                    let prs = self.pull_requests.as_slice().to_vec();
                    let complete_refresh = self.pr_refresh_epoch > 0
                        && self.pr_refresh_error.is_none()
                        && !self.pr_refresh_incomplete;
                    let covered_projects = self.pr_refresh_covered_projects.clone();
                    let errored_projects = self.pr_refresh_errored_projects.clone();
                    self.observe_master_pr_changes_detailed(
                        &env_id,
                        &prs,
                        complete_refresh,
                        &covered_projects,
                        &errored_projects,
                    );
                }
                if self.pr_page_key.is_none() {
                    self.sync_pr_page();
                }
            }
            ClientEvent::PullRequestsFailed { refresh_epoch, error } => {
                self.note_pr_rate_limit_error(None, &error);
                if refresh_epoch > 0 && refresh_epoch == self.pr_refresh_epoch {
                    self.pr_refresh_error.get_or_insert(error);
                    self.settle_pr_batch(refresh_epoch);
                }
            }
            ClientEvent::PullRequestsInvalidated { detail_only_key } => {
                if let Some(key) = detail_only_key {
                    self.pr_detail_invalidating = false;
                    if self.active_pr_view.as_ref().is_some_and(|v| v.key == key) {
                        self.reload_active_pr_detail_fresh();
                    }
                } else {
                    self.pr_page_invalidating = false;
                    if self.pr_issues_subtab == 1 {
                        self.refresh_issues();
                    } else {
                        self.refresh_focused_pull_requests_opts(true, true, true, false);
                        if self
                            .active_pr_view
                            .as_ref()
                            .is_some_and(|v| self.is_focused_env(v.environment_id.as_deref()))
                        {
                            self.reload_active_pr_detail_fresh();
                        }
                    }
                }
            }
            ClientEvent::PullRequestDetailLoaded { key, detail } => {
                self.handle_pr_detail_loaded(None, key, *detail);
            }
            ClientEvent::PullRequestSummaryLoaded { key, summary } => {
                self.handle_pr_summary_loaded(None, key, *summary);
            }
            ClientEvent::PullRequestsChanged(refresh) => self.pull_requests_changed(&refresh),
            ClientEvent::PullRequestChecksLoaded { key, checks } => {
                self.show_pr_checks(&key, checks);
            }
            ClientEvent::PullRequestStackLoaded { key, stack } => {
                self.handle_pr_stack_loaded(None, key, stack);
            }
            ClientEvent::PullRequestStackFailed { key, error } => {
                self.handle_pr_stack_failed(None, key, error);
            }
            ClientEvent::PullRequestPreviewLoaded { key, preview } => {
                self.pr_link_preview_in_flight.remove(&key);
                self.pr_link_preview_failed.remove(&key);
                self.cache_pr_link_preview(key, *preview);
            }
            ClientEvent::PullRequestPreviewFailed { key } => {
                self.pr_link_preview_in_flight.remove(&key);
                self.note_pr_link_preview_failed(key);
            }
            ClientEvent::PullRequestActivityLoaded { key, activity } => {
                self.handle_pr_activity_loaded(None, key, activity);
            }
            ClientEvent::PullRequestActivityFailed { key, error } => {
                self.handle_pr_activity_failed(None, key, error);
            }
            ClientEvent::PullRequestDiffLoaded { key, diff } => {
                self.handle_pr_diff_loaded(None, key, diff);
            }
            ClientEvent::PullRequestDiffFailed { key, error } => {
                self.handle_pr_diff_failed(None, key, error);
            }
            ClientEvent::PullRequestDetailFailed { key, error } => {
                self.handle_pr_detail_failed(None, key, error);
            }
            ClientEvent::PullRequestActionDone {
                key,
                message,
                summary,
                merge,
            } => {
                self.handle_pr_action_done(None, key, message, summary, merge);
            }
            ClientEvent::PullRequestActionFailed { key, error } => {
                self.handle_pr_action_failed(None, key, error);
            }
            ClientEvent::PullRequestFilesViewedLoaded {
                key,
                head_generation,
                result,
            } => {
                self.handle_pr_files_viewed_loaded(None, key, head_generation, result);
            }
            ClientEvent::PullRequestFilesViewedSaved {
                key,
                head_generation,
                files,
                result,
            } => {
                self.handle_pr_files_viewed_saved(None, key, head_generation, files, result);
            }
            ClientEvent::PullRequestReviewGuideLoaded {
                key,
                head_generation,
                result,
            } => {
                self.handle_pr_review_guide_loaded(None, key, head_generation, result);
            }
            ClientEvent::PullRequestArtifactsLoaded {
                key,
                page,
                head_generation,
                result,
            } => {
                self.handle_pr_artifacts_loaded(None, key, page, head_generation, result);
            }
            ClientEvent::IssuesLoaded {
                result: res,
                merge,
                refresh_epoch,
            } => {
                let replace_first_of_epoch = refresh_epoch > 0
                    && refresh_epoch == self.issue_refresh_epoch
                    && self.issue_refresh_epoch_started != refresh_epoch;
                if !merge || replace_first_of_epoch {
                    if refresh_epoch > 0 {
                        self.issue_refresh_epoch_started = refresh_epoch;
                    }
                    self.issues = res.entries.into();
                } else {
                    for incoming in res.entries {
                        let incoming_id = super::issue_detail::issue_identity(&incoming);
                        upsert_by(&mut self.issues, incoming, |a, b| {
                            super::issue_detail::issue_identity(a) == incoming_id
                                && a.project_id == b.project_id
                        });
                    }
                }
                self.issues.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                if refresh_epoch == self.issue_refresh_epoch {
                    self.issue_refresh_settled = refresh_epoch;
                }
                self.issues_loaded_once = true;
                self.issue_last_refreshed_at = Some(Instant::now());
                self.clear_issue_rate_limit(None);
                self.persist_warm_cache();
            }
            ClientEvent::IssueDetailLoaded { key, generation, detail } => {
                self.issue_detail_loaded(key, generation, *detail);
            }
            ClientEvent::IssueDetailFailed { key, generation, error } => {
                let error = self.humanize_server_error(&error);
                self.issue_detail_failed(&key, generation, error);
            }
            ClientEvent::IssueActionDone { key, notice } => {
                self.finish_issue_action_done(&key, notice);
            }
            ClientEvent::IssueActionFailed { key, error } => {
                self.finish_issue_action_failed(&key, error);
            }
            ClientEvent::IssueLinkedThreadsLoaded { key, result } => {
                self.finish_issue_linked_threads(&key, result);
            }
            ClientEvent::ThreadIssueLinkFinished {
                thread_id,
                linked,
                result,
            } => {
                self.finish_thread_issue_link(&thread_id, linked, result);
            }
            ClientEvent::IssuesFailed { refresh_epoch, error } => {
                self.note_issue_rate_limit_error(None, &error);
                if refresh_epoch > 0 && refresh_epoch == self.issue_refresh_epoch {
                    self.issue_refresh_settled = refresh_epoch;
                    // With nothing to list, the list says it itself.
                    if !self.issues.is_empty()
                        && self.active_tab == WorkspaceTab::PullRequests
                        && self.pr_issues_subtab == 1
                    {
                        self.set_error_banner(error.clone());
                    }
                    self.issue_refresh_error = Some(error);
                }
            }
            ClientEvent::WorkflowsLoaded(snap) => {
                self.finish_refresh_spin(RefreshTarget::Automations);
                self.workflow_replies.retain(|(run, name), _| {
                    snap.questions.iter().any(|q| &q.run_id == run && &q.name == name)
                });
                self.workflows = snap;
                self.workflows_feed = FeedState::Ready;
            }
            ClientEvent::WorkflowsFailed(error) => self.workflows_feed = FeedState::Failed(error),
            ClientEvent::WorkflowQuestionAnswered { run_id, name, result } => {
                self.finish_workflow_answer(run_id, name, result);
            }
            ClientEvent::WorkflowDefinitionsLoaded(result) => {
                self.finish_workflow_definitions_loaded(result);
            }
            ClientEvent::WorkflowDefinitionSaved { name, result } => {
                self.finish_workflow_definition_saved(name, result);
            }
            ClientEvent::WorkflowDefinitionDeleted { name, result } => {
                self.finish_workflow_definition_deleted(name, result);
            }
            ClientEvent::ScheduledTasksLoaded(res) => {
                self.finish_refresh_spin(RefreshTarget::Automations);
                self.show_scheduled_tasks(res);
            }
            ClientEvent::ScheduledTasksFailed(error) => {
                self.scheduled_tasks_feed = FeedState::Failed(error);
            }
            ClientEvent::ScheduledTaskSaved(result) => self.finish_scheduled_task(result),
            ClientEvent::ScheduledTaskStarted { id, result } => {
                self.finish_starting_task(&id, result);
            }
            ClientEvent::ScheduledTaskWebhookTokenRotated { id, result } => {
                self.finish_rotate_webhook_token(&id, result);
            }
            ClientEvent::ScheduledTaskWebhookDeliveriesLoaded { id, result } => {
                self.finish_webhook_deliveries_loaded(&id, result);
            }
            ClientEvent::ScheduledTaskWebhookDeliveryLoaded { id, delivery_id, result } => {
                self.finish_webhook_delivery_loaded(&id, &delivery_id, result);
            }
            ClientEvent::RecapUsageLoaded { id, summary } => {
                self.recaps.finish_usage(id, summary.map(|s| *s));
            }
            ClientEvent::WrappedHistoryLoaded(result) => {
                self.finish_wrapped_history_loaded(result);
            }
            ClientEvent::UsageSummaryLoaded(summary) => {
                let summary = std::sync::Arc::new(*summary);
                let needs_fresh = !self.usage_awaiting_fresh && summary.has_refreshing_source();
                // A previous window can finish after the user has already switched ranges.
                if !self.usage_bounds.matches(&summary) {
                    return;
                }
                self.usage_cache.insert(self.usage_window, std::sync::Arc::clone(&summary));
                self.usage_summary = summary;
                self.usage_summary_window = Some(self.usage_window);
                self.usage_error = None;
                if needs_fresh {
                    self.load_usage_summary_inner(true);
                } else {
                    self.usage_loading = false;
                    self.usage_awaiting_fresh = false;
                    self.finish_refresh_spin(RefreshTarget::Usage);
                }
            }
            ClientEvent::UsageSummaryFailed { bounds, error } => {
                // A range the user has left has no one to tell.
                if *bounds == self.usage_bounds {
                    self.usage_loading = false;
                    self.usage_awaiting_fresh = false;
                    self.usage_error = Some(error);
                }
            }
            ClientEvent::StatusBarUsageLoaded(summary) => {
                self.finish_status_bar_usage_loaded(summary);
            }
            ClientEvent::ProviderLimitsRefreshed(result) => {
                self.limits_loading = false;
                self.limits_error = result.err();
                self.sync_usage_quota_streak();
            }
            ClientEvent::Notice(msg) => {
                self.set_notice_banner(msg);
            }
            ClientEvent::SshForwardFailed(err) => self.report_connect_problem(err),
            ClientEvent::Error(err) => {
                let cloud_was_busy = std::mem::take(&mut self.cloud_busy);
                self.usage_loading = false;
                self.usage_awaiting_fresh = false;
                self.usage_bar.reset_for_server_change();
                self.finish_refresh_spin(RefreshTarget::CloudEnvironments);
                self.finish_refresh_spin(RefreshTarget::Usage);
                self.loading_threads.clear();
                // A failed SSH tunnel reports that it is gone before it says why.
                let was_connecting =
                    self.connect_request.take().is_some() || self.is_connecting();
                if was_connecting {
                    self.connection = ConnectionState::Disconnected;
                    self.clear_filled_in_credential();
                    self.clear_in_flight_refresh_spins();
                    self.active_modal = ActiveModal::Connect;
                }
                if was_connecting || cloud_was_busy {
                    self.report_connect_problem(err);
                } else {
                    self.set_error_banner(err);
                }
            }
            ClientEvent::BrowserTabs { thread_id, list } => self.browser_tabs_listed(thread_id, list),
            ClientEvent::BrowserTabsChanged(news) => self.browser_tabs_changed(news),
            ClientEvent::BrowserTabOpened { thread_id, result } => {
                self.browser_tab_opened(thread_id, result.map(|t| *t));
            }
            ClientEvent::BrowserPage { watch, news } => self.browser_page_says(watch, news),
            ClientEvent::LocalSites(sites) => self.local_sites_found(sites),
            ClientEvent::BrowserDownloadSaved { to, result, quarantined } => {
                self.handle_browser_download_saved(to, result, quarantined);
            }
            ClientEvent::Disconnected => {
                let cur_env = self.environment.environment_id.clone();
                self.host_resources.mark_disconnected();
                self.clear_master_prefetches_for_env(&cur_env);
                self.lose_browser_page();
                self.panel_access.reset_server_jobs();
                self.connected_via_t3_connect = false;
                self.last_connected_server_key = None;
                self.reset_recaps();
                self.reset_scratch();
                self.reset_master_transient();
                self.reset_runtime_requests();
                self.pending_guest_share = None;
                self.revoking_guest_shares.clear();
                self.usage_loading = false;
                self.usage_awaiting_fresh = false;
                self.usage_bar.reset_for_server_change();
                self.clear_in_flight_refresh_spins();
                self.pr_page_invalidating = false;
                self.pr_detail_invalidating = false;
                self.pr_page_detail_refresh_key = None;
                self.pr_refresh_expected_batches = 0;
                self.pr_refresh_received_batches = 0;
                self.connection = ConnectionState::Disconnected;
            }
        }
    }

    /// Reconciles a `pullRequests.list` row against already-known client state and cached PR
    /// detail. GitHub's listing query omits `mergeQueue`, `autoMergeEnabled`, `autoMergeMethod`,
    /// and `rebaseRequired`, and its search index can lag behind `pullRequests.detail` / action
    /// responses. Preserving fresher state and detail-only merge-queue fields prevents queued PRs
    /// from ping-ponging across lanes or regressing in sort order on refreshes.
    fn reconcile_incoming_pr_list_entry(
        &self,
        existing: Option<&PullRequestEntry>,
        known_merged_in_threads: &HashSet<(String, u64)>,
        incoming: &mut PullRequestEntry,
    ) {
        let key = incoming.key();
        let cached_detail = self
            .active_pr_view
            .as_ref()
            .filter(|v| {
                self.is_focused_env(v.environment_id.as_deref())
                    && v.key.eq_ignore_ascii_case(&key)
            })
            .and_then(|v| v.detail.as_ref())
            .or_else(|| {
                self.cached_pr_views
                    .get(&key)
                    .filter(|v| self.is_focused_env(v.environment_id.as_deref()))
                    .or_else(|| {
                        self.cached_pr_views.values().find(|v| {
                            self.is_focused_env(v.environment_id.as_deref())
                                && v.key.eq_ignore_ascii_case(&key)
                        })
                    })
                    .and_then(|v| v.detail.as_ref())
            });
        let known_merged_globally = !incoming.repository.is_empty()
            && self.is_pr_known_merged_globally(&incoming.repository, incoming.number);
        reconcile_incoming_pr_list_entry_with_detail(
            existing,
            cached_detail,
            known_merged_in_threads,
            known_merged_globally,
            incoming,
        );
    }

    pub(super) fn handle_pr_summary_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        summary: PullRequestEntry,
    ) {
        self.clear_pr_rate_limit(env_id);
        if self.is_focused_env(env_id) {
            self.pr_follow.note_pr_fresh(&key, Instant::now());
        }
        let seen = SeenPullRequest::in_entry(&summary);
        let apply_to_list = |list: &mut [PullRequestEntry]| {
            update_listed_entries(list, &seen, |entry| {
                if summary.author.is_some() {
                    entry.author = summary.author.clone();
                }
                entry.review_decision = summary.review_decision.clone();
                if !summary.mergeability.is_empty()
                    && (!summary.mergeability.eq_ignore_ascii_case("unknown")
                        || entry.mergeability.is_empty())
                {
                    entry.mergeability = summary.mergeability.clone();
                }
                if summary.stack.is_some() {
                    entry.stack = summary.stack.clone();
                }
                if summary.additions > 0 || summary.deletions > 0 {
                    entry.additions = summary.additions;
                    entry.deletions = summary.deletions;
                }
                if seen.is_open() {
                    if summary.rebase_required.is_some() {
                        entry.rebase_required = summary.rebase_required;
                    }
                    if summary.auto_merge_enabled.is_some() {
                        entry.auto_merge_enabled = summary.auto_merge_enabled;
                    }
                    if summary.auto_merge_method.is_some() {
                        entry.auto_merge_method = summary.auto_merge_method.clone();
                    }
                    entry.merge_queue = summary.merge_queue.clone();
                }
            });
        };
        if self.is_focused_env(env_id) {
            apply_to_list(&mut self.pull_requests);
            sync_pr_entry_to_threads(&mut self.threads, &mut self.archived_threads, &summary);
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            apply_to_list(&mut server.live.pull_requests);
            sync_pr_entry_to_threads(
                &mut server.threads,
                &mut server.live.archived_threads,
                &summary,
            );
        }
        self.sync_pr_entry_to_view(env_id, &key, &summary);
        let summary_key = summary.key();
        if !summary_key.eq_ignore_ascii_case(&key) {
            self.sync_pr_entry_to_view(env_id, &summary_key, &summary);
        }
        if self.active_pr_view.as_ref().is_some_and(|v| {
            v.key.eq_ignore_ascii_case(&key) || v.key.eq_ignore_ascii_case(&summary_key)
        }) {
            self.reconcile_pr_merge_ui();
        }
        self.observe_master_single_pr(env_id, &summary);
    }

    pub(super) fn sync_pr_entry_to_view(
        &mut self,
        env_id: Option<&str>,
        key: &str,
        summary: &PullRequestEntry,
    ) {
        if summary.state.is_empty() {
            return;
        }
        let Some(view) = self.pr_view_for_env_mut(env_id, key) else {
            return;
        };
        let stale = view.detail.as_ref().is_some_and(|old| {
            is_stale_pr_update(&old.state, &old.updated_at, &summary.state, &summary.updated_at)
        });
        if stale {
            return;
        }
        let state_changed = view
            .detail
            .as_ref()
            .is_some_and(|d| !d.state.eq_ignore_ascii_case(&summary.state))
            || view
                .fallback_state
                .as_deref()
                .is_some_and(|st| !st.eq_ignore_ascii_case(&summary.state));
        if state_changed {
            view.invalidated = true;
        }
        view.fallback_state = Some(summary.state.clone());
        if !summary.title.is_empty() {
            view.fallback_title = Some(summary.title.clone());
        }
        if let Some(d) = view.detail.as_mut() {
            d.state = summary.state.clone();
            d.is_draft = summary.is_draft;
            if !summary.title.is_empty() {
                d.title = summary.title.clone();
            }
            if summary.review_decision.is_some() || !summary.state.eq_ignore_ascii_case("open") {
                d.review_decision = summary.review_decision.clone();
            }
            if !summary.mergeability.is_empty()
                && (!summary.mergeability.eq_ignore_ascii_case("unknown")
                    || d.mergeability.is_empty())
            {
                d.mergeability = summary.mergeability.clone();
            }
            if summary.state.eq_ignore_ascii_case("open") {
                if summary.auto_merge_enabled.is_some() {
                    d.auto_merge_enabled = summary.auto_merge_enabled;
                }
                if summary.auto_merge_method.is_some() {
                    d.auto_merge_method = summary.auto_merge_method.clone();
                }
                if summary.merge_queue.is_some() {
                    d.merge_queue = summary.merge_queue.as_deref().cloned();
                }
            } else {
                d.auto_merge_enabled = Some(false);
                d.auto_merge_method = None;
                d.merge_queue = None;
            }
            if !summary.updated_at.is_empty() {
                d.updated_at = summary.updated_at.clone();
            }
        }
    }

    fn apply_known_merged_prs_to_links(&self, links: &mut [crate::protocol::ThreadPullRequestLink]) {
        for link in links {
            if link.number == 0 || link.repository.is_empty() {
                continue;
            }
            if link
                .snapshot
                .as_deref()
                .and_then(|s| s.state.as_deref())
                .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            {
                continue;
            }
            let merged_in_list = self
                .pr_entry_for(&link.repository, "", link.number)
                .is_some_and(|e| e.state.eq_ignore_ascii_case("merged"));
            let merged_in_view = !merged_in_list
                && (self.active_pr_view.is_some() || !self.cached_pr_views.is_empty())
                && {
                    let is_merged_view = |v: &OpenPullRequestView| {
                        self.is_focused_env(v.environment_id.as_deref())
                            && v.number == link.number
                            && v.repository.eq_ignore_ascii_case(&link.repository)
                            && (v
                                .detail
                                .as_ref()
                                .is_some_and(|d| d.state.eq_ignore_ascii_case("merged"))
                                || v.fallback_state
                                    .as_deref()
                                    .is_some_and(|st| st.eq_ignore_ascii_case("merged")))
                    };
                    self.active_pr_view.as_ref().is_some_and(is_merged_view)
                        || self.cached_pr_views.values().any(is_merged_view)
                };
            if merged_in_list || merged_in_view {
                let snap = link.snapshot.get_or_insert_with(Default::default);
                snap.state = Some("merged".to_owned());
                snap.is_draft = Some(false);
            }
        }
    }

    fn propagate_merged_thread_pr_links(&mut self, links: &[crate::protocol::ThreadPullRequestLink]) {
        let mut merged: Vec<(String, u64)> = Vec::new();
        for link in links {
            if link.number == 0 || link.repository.is_empty() {
                continue;
            }
            if link
                .snapshot
                .as_deref()
                .and_then(|s| s.state.as_deref())
                .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            {
                merged.push((link.repository.to_ascii_lowercase(), link.number));
            }
        }
        if merged.is_empty() {
            return;
        }
        let needs_list_update = self.pull_requests.iter().any(|e| {
            !e.state.eq_ignore_ascii_case("merged")
                && merged
                    .iter()
                    .any(|(r, n)| e.number == *n && e.repository.eq_ignore_ascii_case(r))
        });
        if needs_list_update {
            for e in &mut self.pull_requests {
                if !e.state.eq_ignore_ascii_case("merged")
                    && merged
                        .iter()
                        .any(|(r, n)| e.number == *n && e.repository.eq_ignore_ascii_case(r))
                {
                    e.state = "merged".to_owned();
                    e.is_draft = false;
                    e.auto_merge_enabled = Some(false);
                    e.auto_merge_method = None;
                    e.merge_queue = None;
                }
            }
        }
        let focused_id = self.environment.environment_id.clone();
        let mark_view_merged = |v: &mut OpenPullRequestView| {
            let is_focused = match v.environment_id.as_deref() {
                None | Some("") => true,
                Some(eid) => eid == focused_id,
            };
            if !is_focused {
                return;
            }
            if !merged
                .iter()
                .any(|(r, n)| v.number == *n && v.repository.eq_ignore_ascii_case(r))
            {
                return;
            }
            let detail_not_merged = v
                .detail
                .as_ref()
                .is_some_and(|d| !d.state.eq_ignore_ascii_case("merged"));
            let fallback_not_merged = !v
                .fallback_state
                .as_deref()
                .is_some_and(|st| st.eq_ignore_ascii_case("merged"));
            if detail_not_merged || fallback_not_merged {
                v.invalidated = true;
                v.fallback_state = Some("merged".to_owned());
                if let Some(d) = v.detail.as_mut()
                    && !d.state.eq_ignore_ascii_case("merged")
                {
                    d.state = "merged".to_owned();
                    d.is_draft = false;
                    d.auto_merge_enabled = Some(false);
                    d.auto_merge_method = None;
                    d.merge_queue = None;
                }
            }
        };
        if let Some(v) = self.active_pr_view.as_mut() {
            mark_view_merged(v);
        }
        for v in self.cached_pr_views.values_mut() {
            mark_view_merged(v);
        }
        for (repo_lower, num) in &merged {
            self.note_master_pr_terminal(None, repo_lower, *num, "merged", false);
        }
    }

    fn reconcile_threads_with_live_prs(&mut self) {
        let mut merged_from_threads: Vec<crate::protocol::ThreadPullRequestLink> = Vec::new();
        for thr in &self.threads {
            for link in &thr.pull_requests {
                if link.number > 0
                    && !link.repository.is_empty()
                    && link
                        .snapshot
                        .as_deref()
                        .and_then(|s| s.state.as_deref())
                        .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                {
                    merged_from_threads.push(link.clone());
                }
            }
        }
        if !merged_from_threads.is_empty() {
            self.propagate_merged_thread_pr_links(&merged_from_threads);
        }
        let mut known_merged: HashSet<(String, u64)> = HashSet::new();
        for e in &self.pull_requests {
            if e.state.eq_ignore_ascii_case("merged") && !e.repository.is_empty() {
                known_merged.insert((e.repository.to_ascii_lowercase(), e.number));
            }
        }
        for v in self.active_pr_view.iter().chain(self.cached_pr_views.values()) {
            if self.is_focused_env(v.environment_id.as_deref())
                && !v.repository.is_empty()
                && (v
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.state.eq_ignore_ascii_case("merged"))
                    || v.fallback_state
                        .as_deref()
                        .is_some_and(|st| st.eq_ignore_ascii_case("merged")))
            {
                known_merged.insert((v.repository.to_ascii_lowercase(), v.number));
            }
        }
        if known_merged.is_empty() {
            return;
        }
        let needs_thread_update = self.threads.iter().any(|t| {
            t.pull_requests.iter().any(|l| {
                l.number > 0
                    && !l.repository.is_empty()
                    && !l
                        .snapshot
                        .as_deref()
                        .and_then(|s| s.state.as_deref())
                        .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                    && known_merged.contains(&(l.repository.to_ascii_lowercase(), l.number))
            })
        });
        if needs_thread_update {
            for t in &mut self.threads {
                for l in &mut t.pull_requests {
                    if l.number > 0
                        && !l.repository.is_empty()
                        && !l
                            .snapshot
                            .as_deref()
                            .and_then(|s| s.state.as_deref())
                            .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                        && known_merged.contains(&(l.repository.to_ascii_lowercase(), l.number))
                    {
                        let snap = l.snapshot.get_or_insert_with(Default::default);
                        snap.state = Some("merged".to_owned());
                        snap.is_draft = Some(false);
                    }
                }
            }
        }
    }

    pub(super) fn handle_pr_detail_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        detail: crate::protocol::PullRequestDetail,
    ) {
        if self.pr_page_detail_refresh_key.as_deref() == Some(key.as_str()) {
            self.pr_page_detail_refresh_key = None;
        }
        let fresh_checks_state = PullRequestCheck::overall(&detail.checks).map(str::to_owned);
        let detail_effective_mergeability: Option<&str> = crate::protocol::pr_mergeability_is_known(
            Some(detail.mergeability.as_str()),
        )
        .then_some(detail.mergeability.as_str())
        .or_else(|| {
            detail
                .merge_state_status
                .as_deref()
                .filter(|s| crate::protocol::pr_mergeability_is_known(Some(s)))
        });
        let detail_effective_rebase = detail.rebase_required.or_else(|| {
            detail
                .base_comparison
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("behind"))
                .then_some(true)
        });
        let detail_master_snap = (
            detail.repository.clone(),
            detail.number,
            detail.project_id.clone(),
            super::master_feed::PrSignalSnapshot::from_detail(&detail),
        );
        let seen = SeenPullRequest {
            repository: &detail.repository,
            number: detail.number,
            url: &detail.url,
            state: &detail.state,
            title: &detail.title,
            head_branch: &detail.head_branch,
            base_branch: &detail.base_branch,
            is_draft: detail.is_draft,
            checks_state: fresh_checks_state.as_deref(),
            rebase_required: detail_effective_rebase,
            updated_at: &detail.updated_at,
        };
        let apply_detail_to_env = |prs: &mut [PullRequestEntry],
                                   threads: &mut [ThreadShell],
                                   archived: &mut [ThreadShell]| {
            update_listed_entries(prs, &seen, |entry| {
                if detail.author.is_some() {
                    entry.author = detail.author.clone().map(Box::new);
                }
                entry.review_decision = detail.review_decision.clone();
                if let Some(m) = detail_effective_mergeability {
                    entry.mergeability = m.to_owned();
                } else if !detail.mergeability.is_empty() && entry.mergeability.is_empty() {
                    entry.mergeability = detail.mergeability.clone();
                }
                if entry.created_at.is_empty() && !detail.created_at.is_empty() {
                    entry.created_at = detail.created_at.clone();
                }
                if detail.stack.is_some() {
                    entry.stack = detail.stack.clone().map(Box::new);
                }
                entry.additions = detail.additions as u32;
                entry.deletions = detail.deletions as u32;
                if seen.is_open() {
                    entry.rebase_required = detail_effective_rebase;
                    if detail.auto_merge_enabled.is_some() {
                        entry.auto_merge_enabled = detail.auto_merge_enabled;
                    }
                    entry.auto_merge_method = detail.auto_merge_method.clone();
                    entry.merge_queue = detail.merge_queue.clone().map(Box::new);
                }
            });
            sync_linked_snapshots(threads, archived, &seen, |snap| {
                snap.additions = Some(detail.additions);
                snap.deletions = Some(detail.deletions);
                snap.changed_files = Some(detail.changed_files);
                snap.review_decision = detail.review_decision.clone();
                if let Some(m) = detail_effective_mergeability {
                    snap.mergeability = Some(m.to_owned());
                } else if !detail.mergeability.is_empty() && snap.mergeability.is_none() {
                    snap.mergeability = Some(detail.mergeability.clone());
                }
            });
        };
        if self.is_focused_env(env_id) {
            apply_detail_to_env(
                &mut self.pull_requests,
                &mut self.threads,
                &mut self.archived_threads,
            );
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            apply_detail_to_env(
                &mut server.live.pull_requests,
                &mut server.threads,
                &mut server.live.archived_threads,
            );
        }
        let preview_seed = super::panels::pr_preview_from_detail(&detail);
        self.cache_pr_link_preview(key.clone(), preview_seed);
        self.pr_link_preview_in_flight.remove(&key);
        self.pr_link_preview_failed.remove(&key);
        self.clear_pr_rate_limit(env_id);
        let now = Instant::now();
        if self.is_focused_env(env_id) {
            self.pr_follow.note_pr_fresh(&key, now);
        }
        let is_active = self.active_pr_view.as_ref().is_some_and(|v| {
            v.key == key && self.same_view_env(v.environment_id.as_deref(), env_id)
        });
        let mut fetch_stack: Option<ClientCommand> = None;
        let mut reload_diff_for_active = false;
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.loading = false;
            view.error = None;
            view.detail_loaded_at = Some(now);
            view.invalidated = false;
            let stale_for_view = view.detail.as_ref().is_some_and(|old| {
                is_stale_pr_update(&old.state, &old.updated_at, &detail.state, &detail.updated_at)
            });
            if !stale_for_view {
                if !detail.url.is_empty() {
                    view.url = detail.url.clone();
                }
                let pushed = view
                    .detail
                    .as_ref()
                    .is_some_and(|old| old.head_sha.is_some() && old.head_sha != detail.head_sha);
                let supports_stacks = detail
                    .capabilities
                    .as_ref()
                    .is_some_and(|c| c.stacks == Some(true));
                let armed_method = detail.auto_merge_method.clone();
                view.detail = Some(detail);
                if let Some(method) = armed_method
                    && view.allowed_merge_methods().iter().any(|m| m == &method)
                {
                    view.merge_method = method;
                }
                // Only fetch stack metadata for actively open PRs or explicit merge rechecks —
                // never cascade stack RPCs from passive hover prefetches.
                if (is_active || !view.prefetched_only)
                    && supports_stacks
                    && (pushed || !view.stack_requested)
                {
                    view.stack_requested = true;
                    if pushed {
                        view.stack_loaded = false;
                        view.stack_error = None;
                    }
                    if !view.project_id.is_empty() && !view.repository.is_empty() {
                        fetch_stack = Some(ClientCommand::LoadPullRequestStack {
                            project_id: view.project_id.clone(),
                            host: view.host.clone(),
                            repository: view.repository.clone(),
                            number: view.number,
                        });
                    }
                }
                if pushed {
                    view.bump_head_generation();
                }
                if pushed && view.diff.is_some() {
                    view.drop_diff();
                    reload_diff_for_active = true;
                }
            }
        }
        if reload_diff_for_active && is_active {
            self.ensure_active_pr_diff_loaded();
        }
        if let Some(cmd) = fetch_stack {
            self.send_to_pr_env(env_id, cmd);
        }
        if self.env_review_guides_enabled(env_id) && is_active {
            self.ensure_active_pr_review_guide_loaded();
        }
        self.reconcile_pr_merge_ui();
        let (repo, num, proj_id, snap) = detail_master_snap;
        self.observe_master_pr_snapshot(env_id, &repo, num, &proj_id, snap);
    }

    pub(super) fn handle_pr_detail_failed(&mut self, env_id: Option<&str>, key: String, error: String) {
        self.note_pr_rate_limit_error(env_id, &error);
        if self.pr_page_detail_refresh_key.as_deref() == Some(key.as_str()) {
            self.pr_page_detail_refresh_key = None;
        }
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.loading = false;
            view.error = Some(error);
        }
    }

    pub(super) fn handle_pr_stack_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        stack: Option<crate::protocol::PullRequestStack>,
    ) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.stack_requested = true;
            view.stack_loaded = true;
            view.stack_error = None;
            view.stack = stack;
        }
        self.reconcile_pr_merge_ui();
    }

    pub(super) fn handle_pr_stack_failed(&mut self, env_id: Option<&str>, key: String, error: String) {
        self.note_pr_rate_limit_error(env_id, &error);
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.stack_requested = false;
            view.stack_loaded = false;
            view.stack_error = Some(error);
        }
    }

    pub(super) fn handle_pr_activity_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        activity: crate::protocol::PullRequestActivity,
    ) {
        self.clear_pr_rate_limit(env_id);
        let now = Instant::now();
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.activity = Some(activity);
            view.activity_requested = true;
            view.activity_error = None;
            view.activity_loaded_at = Some(now);
        }
        self.place_pr_comments(&key);
    }

    pub(super) fn handle_pr_activity_failed(&mut self, env_id: Option<&str>, key: String, error: String) {
        self.note_pr_rate_limit_error(env_id, &error);
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.activity_requested = false;
            view.activity_error = Some(error);
        }
    }

    pub(super) fn handle_pr_diff_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        diff: crate::protocol::PullRequestDiffResult,
    ) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            let mut parsed = parse_diff(&diff.patch);
            crate::ui::diff_view::trim_diff_word_changes(&mut parsed);
            let mut next = DiffState::new(parsed);
            for i in 0..next.files().len() {
                next.set_collapsed(i, true);
            }
            let valid_paths: HashSet<String> =
                next.files().iter().map(|f| f.path().to_owned()).collect();
            view.viewed_files.retain(|p| valid_paths.contains(p));
            view.diff_state = next;
            view.diff = Some(PrDiffMeta {
                truncated: diff.truncated,
                has_more: diff.next_cursor.is_some(),
            });
            view.diff_error = None;
        }
        self.check_line_comments(&key);
        self.place_pr_comments(&key);
    }

    pub(super) fn handle_pr_diff_failed(&mut self, env_id: Option<&str>, key: String, error: String) {
        self.note_pr_rate_limit_error(env_id, &error);
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.diff_requested = false;
            view.diff_error = Some(error);
        }
    }

    pub(super) fn handle_pr_action_done(
        &mut self,
        env_id: Option<&str>,
        key: String,
        message: String,
        summary: Option<Box<PullRequestEntry>>,
        merge: Option<MergeOutcome>,
    ) {
        let was_in_queue = self
            .pr_view_for_env_mut(env_id, &key)
            .and_then(|v| v.detail.as_ref())
            .is_some_and(|d| d.merge_queue.is_some())
            || self
                .pull_requests_for_env(env_id)
                .iter()
                .any(|p| p.key() == key && p.merge_queue.is_some());
        let pr_number = self
            .pr_view_for_env_mut(env_id, &key)
            .map(|v| v.number)
            .or_else(|| summary.as_deref().map(|s| s.number));
        let done = self
            .pr_view_for_env_mut(env_id, &key)
            .and_then(|v| v.action_busy.take());
        self.pr_review_answered(&key, None);
        let mut notice = message;
        let non_merged_outcome = merge.filter(|o| *o != MergeOutcome::Merged);
        let enqueued_on_merge = (done.as_deref() == Some("merge")
            && summary
                .as_deref()
                .is_some_and(|s| s.state.eq_ignore_ascii_case("open")))
            || non_merged_outcome.is_some();
        if enqueued_on_merge {
            if let Some(outcome) = non_merged_outcome {
                self.note_merge_requested(&key, outcome);
            } else {
                self.pr_after_merge = None;
            }
            if let Some(sum) = summary.as_deref() {
                self.apply_pr_action_summary(&key, sum);
                notice = if let Some(mq) = sum.merge_queue.as_ref() {
                    merge_queue_added_notice(sum.number, mq.position)
                } else if sum.auto_merge_enabled == Some(true) {
                    format!("Enabled auto-merge on PR #{}", sum.number)
                } else {
                    format!("Merge requested for PR #{}", sum.number)
                };
            }
        } else {
            if let Some(action) = done.as_deref() {
                self.finish_pr_action(&key, action);
            }
            if let Some(sum) = summary.as_deref() {
                self.apply_pr_action_summary(&key, sum);
                if done.as_deref() == Some("enable-auto-merge")
                    && let Some(mq) = sum.merge_queue.as_ref()
                {
                    notice = merge_queue_added_notice(sum.number, mq.position);
                }
            }
            if done.as_deref() == Some("disable-auto-merge")
                && was_in_queue
                && let Some(num) = pr_number
            {
                notice = format!("Removed PR #{num} from merge queue");
            }
        }
        self.set_notice_banner(notice);
        self.note_pr_action_ended(&key, true);
        let reload = self.pr_view_for_env_mut(env_id, &key).map(|view| {
            if matches!(
                done.as_deref(),
                Some("merge" | "enable-auto-merge" | "disable-auto-merge")
            ) {
                view.stack_requested = false;
                view.stack_loaded = false;
                view.stack_error = None;
            }
            ClientCommand::LoadPullRequestDetail {
                project_id: view.project_id.clone(),
                host: view.host.clone(),
                repository: view.repository.clone(),
                number: view.number,
                include_activity: true,
                fresh: true,
            }
        });
        let now = Instant::now();
        let had_summary = summary.is_some();
        let is_merge_action = done.as_deref() == Some("merge");
        if let Some(reload) = reload {
            self.pr_follow.reads_view(&key, now);
            self.send_to_pr_env(env_id, reload);
        }
        if !done.is_some_and(|action| action.contains(':')) && (!had_summary || is_merge_action) {
            self.refresh_open_pull_requests_for_env_opts(env_id, false);
        }
    }

    pub(super) fn handle_pr_action_failed(&mut self, env_id: Option<&str>, key: String, error: String) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key) {
            view.action_busy = None;
        }
        if self.pr_after_merge.as_ref().is_some_and(|(k, _)| k == &key) {
            self.pr_after_merge = None;
        }
        self.note_pr_action_ended(&key, false);
        let (was_review, unsaid) = self.pr_review_answered(&key, Some(&error));
        if let Some(error) = unsaid {
            self.set_error_banner(error);
        }
        if was_review {
            // It may have failed because of a push that isn't shown yet.
            self.recheck_open_pr(&key);
        }
    }

    pub(super) fn handle_pr_files_viewed_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        head_generation: u64,
        result: Result<Box<crate::protocol::PullRequestFilesViewedResult>, String>,
    ) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key)
            && view.head_generation == head_generation
        {
            match result {
                Ok(res) => {
                    let res = *res;
                    view.viewed_files.clear();
                    for f in res.files {
                        if f.state == "viewed" {
                            view.viewed_files.insert(f.path);
                        }
                    }
                    // Re-apply any in-flight optimistic user toggles on top of the server read.
                    for (path, viewed) in &view.pending_viewed_overrides {
                        if *viewed {
                            view.viewed_files.insert(path.clone());
                        } else {
                            view.viewed_files.remove(path);
                        }
                    }
                    for idx in 0..view.diff_state.files().len() {
                        if view.is_file_viewed(idx) {
                            view.diff_state.set_collapsed(idx, true);
                        }
                    }
                }
                Err(_) => {
                    // Older servers without `pullRequests.filesViewed` simply keep local viewed state.
                }
            }
        }
    }

    pub(super) fn handle_pr_files_viewed_saved(
        &mut self,
        env_id: Option<&str>,
        key: String,
        head_generation: u64,
        files: Vec<(String, bool)>,
        result: Result<(), String>,
    ) {
        let mut refetch = false;
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key)
            && view.head_generation == head_generation
        {
            for (path, viewed) in &files {
                if view.pending_viewed_overrides.get(path) == Some(viewed) {
                    view.pending_viewed_overrides.remove(path);
                }
            }
            if result.is_err() {
                view.files_viewed_requested = false;
                refetch = self.active_pr_view.as_ref().is_some_and(|v| v.key == key);
            }
        }
        if let Err(err) = result {
            let msg = self.humanize_server_error(&err);
            self.set_error_banner(msg);
            if refetch {
                self.ensure_active_pr_files_viewed_loaded();
            }
        }
    }

    pub(super) fn handle_pr_review_guide_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        head_generation: u64,
        result: Result<Box<crate::protocol::PullRequestReviewGuideResult>, String>,
    ) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key)
            && view.head_generation == head_generation
        {
            view.review_guide_loading = false;
            match result {
                Ok(res) => {
                    let still_running = matches!(
                        res.run,
                        Some(crate::protocol::PullRequestReviewGuideRun::Running { .. })
                    );
                    view.review_guide = Some(*res);
                    view.review_guide_error = None;
                    if still_running {
                        let delay_secs = if view.review_guide_poll_attempts < 5 {
                            2
                        } else {
                            4
                        };
                        view.review_guide_next_poll = Some(
                            Instant::now() + std::time::Duration::from_secs(delay_secs),
                        );
                    } else {
                        view.review_guide_next_poll = None;
                        view.review_guide_poll_attempts = 0;
                    }
                }
                Err(err) => {
                    view.review_guide_error = Some(err);
                    view.review_guide_next_poll = None;
                }
            }
        }
    }

    pub(super) fn handle_pr_artifacts_loaded(
        &mut self,
        env_id: Option<&str>,
        key: String,
        page: u32,
        head_generation: u64,
        result: Result<Box<crate::protocol::PullRequestArtifacts>, String>,
    ) {
        if let Some(view) = self.pr_view_for_env_mut(env_id, &key)
            && view.head_generation == head_generation
        {
            view.artifacts_loading = false;
            match result {
                Ok(res) => {
                    let res = *res;
                    view.artifacts_page = page;
                    view.artifacts_error = None;
                    if page <= 1 {
                        view.artifacts = Some(res);
                    } else if let Some(existing) = view.artifacts.as_mut() {
                        existing.items.extend(res.items);
                        existing.has_next_page = res.has_next_page;
                        if res.html.is_some() {
                            existing.html = res.html;
                        }
                    } else {
                        view.artifacts = Some(res);
                    }
                }
                Err(err) => {
                    view.artifacts_error = Some(err);
                }
            }
        }
    }
}

/// Whether a finished reply pushes events to the Hub.
pub(super) fn mentions_hub_events(items: &[TimelineItem]) -> bool {
    items.iter().any(|it| {
        matches!(
            it,
            TimelineItem::AssistantMessage { text, streaming: false, .. }
                if crate::hub_events::mentions_hub_event(text)
        )
    })
}

/// Whether two listings are of one pull request in the same project, as far as they say which.
pub(super) fn is_same_listing(a: &PullRequestEntry, b: &PullRequestEntry) -> bool {
    a.number == b.number
        && a.repository.eq_ignore_ascii_case(&b.repository)
        && (a.project_id == b.project_id || a.project_id.is_empty() || b.project_id.is_empty())
}

/// Stable immutable ordering (`created_at DESC`, fallback `#number DESC`, `repository ASC`) so
/// background CI/comment ticks never shuffle rows.
pub(super) fn newest_first(a: &PullRequestEntry, b: &PullRequestEntry) -> std::cmp::Ordering {
    a.created_at
        .is_empty()
        .cmp(&b.created_at.is_empty())
        .then_with(|| b.created_at.cmp(&a.created_at))
        .then_with(|| b.number.cmp(&a.number))
        .then_with(|| a.repository.cmp(&b.repository))
}

/// What the server just said about a pull request that threads may be linked to.
struct SeenPullRequest<'a> {
    repository: &'a str,
    number: u64,
    url: &'a str,
    state: &'a str,
    title: &'a str,
    head_branch: &'a str,
    base_branch: &'a str,
    is_draft: bool,
    checks_state: Option<&'a str>,
    rebase_required: Option<bool>,
    updated_at: &'a str,
}

impl<'a> SeenPullRequest<'a> {
    fn in_entry(entry: &'a PullRequestEntry) -> Self {
        Self {
            repository: &entry.repository,
            number: entry.number,
            url: &entry.url,
            state: &entry.state,
            title: &entry.title,
            head_branch: &entry.head_branch,
            base_branch: &entry.base_branch,
            is_draft: entry.is_draft,
            checks_state: entry.checks_state.as_deref(),
            rebase_required: entry.rebase_required,
            updated_at: &entry.updated_at,
        }
    }

    fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open")
    }
}

/// Brings a pull request up to date in a server's list, unless the list knows something newer.
/// What wasn't said stays as it was, and `rest` sets what depends on where it came from.
fn update_listed_entries(
    list: &mut [PullRequestEntry],
    seen: &SeenPullRequest<'_>,
    rest: impl Fn(&mut PullRequestEntry),
) {
    for entry in list {
        if entry.number != seen.number
            || !entry.repository.eq_ignore_ascii_case(seen.repository)
            || is_stale_pr_update(&entry.state, &entry.updated_at, seen.state, seen.updated_at)
        {
            continue;
        }
        for (field, value) in [
            (&mut entry.title, seen.title),
            (&mut entry.url, seen.url),
            (&mut entry.state, seen.state),
            (&mut entry.head_branch, seen.head_branch),
            (&mut entry.base_branch, seen.base_branch),
            (&mut entry.updated_at, seen.updated_at),
        ] {
            if !value.is_empty() {
                *field = value.to_owned();
            }
        }
        entry.is_draft = seen.is_draft;
        if let Some(checks) = seen.checks_state {
            entry.checks_state = Some(checks.to_owned());
        }
        if !seen.is_open() {
            entry.auto_merge_enabled = Some(false);
            entry.auto_merge_method = None;
            entry.merge_queue = None;
            entry.rebase_required = None;
        }
        rest(entry);
    }
}

/// Brings the snapshots of every thread linked to a pull request up to date, so the Thread
/// Workspace Card, Linked Pull Requests panel, and sidebar PR badges never stay stuck on stale
/// open/failing snapshots after a PR merges or updates. What wasn't said stays as it was, and
/// `rest` sets what depends on where it came from.
fn sync_linked_snapshots(
    threads: &mut [ThreadShell],
    archived: &mut [ThreadShell],
    seen: &SeenPullRequest<'_>,
    rest: impl Fn(&mut ThreadPullRequestSnapshot),
) {
    let links = threads.iter_mut().chain(archived).flat_map(|thr| &mut thr.pull_requests);
    for link in links {
        if link.number != seen.number || !link.repository.eq_ignore_ascii_case(seen.repository) {
            continue;
        }
        let snap = link.snapshot.get_or_insert_with(Default::default);
        // Never regress a merged snapshot back to open/closed.
        if snap.state.as_deref().is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            && !seen.state.eq_ignore_ascii_case("merged")
        {
            continue;
        }
        for (field, value) in [
            (&mut snap.state, seen.state),
            (&mut snap.title, seen.title),
            (&mut snap.head_branch, seen.head_branch),
            (&mut snap.base_branch, seen.base_branch),
            (&mut snap.checks_state, seen.checks_state.unwrap_or_default()),
        ] {
            if !value.is_empty() {
                *field = Some(value.to_owned());
            }
        }
        snap.is_draft = Some(seen.is_draft);
        if !seen.is_open() {
            snap.rebase_required = None;
        } else if seen.rebase_required.is_some() {
            snap.rebase_required = seen.rebase_required;
        }
        rest(snap);
    }
}

/// Syncs a fresh `PullRequestEntry` (from `pullRequests.list` or `pullRequests.summary`) into the
/// threads linked to it.
pub(super) fn sync_pr_entry_to_threads(
    threads: &mut [ThreadShell],
    archived: &mut [ThreadShell],
    entry: &PullRequestEntry,
) {
    if entry.number == 0 || entry.repository.is_empty() {
        return;
    }
    let seen = SeenPullRequest::in_entry(entry);
    sync_linked_snapshots(threads, archived, &seen, |snap| {
        if entry.additions > 0 || entry.deletions > 0 {
            snap.additions = Some(entry.additions as usize);
            snap.deletions = Some(entry.deletions as usize);
        }
        if entry.review_decision.is_some() || !seen.is_open() {
            snap.review_decision = entry.review_decision.clone();
        }
        if !entry.mergeability.is_empty()
            && (!entry.mergeability.eq_ignore_ascii_case("unknown") || snap.mergeability.is_none())
        {
            snap.mergeability = Some(entry.mergeability.clone());
        }
    });
}

pub(super) fn reconcile_incoming_pr_list_entry_with_detail(
    existing: Option<&PullRequestEntry>,
    cached_detail: Option<&crate::protocol::PullRequestDetail>,
    known_merged_in_threads: &HashSet<(String, u64)>,
    known_merged_globally: bool,
    incoming: &mut PullRequestEntry,
) {
    if !incoming.state.eq_ignore_ascii_case("merged") {
        let merged_in_detail = cached_detail.is_some_and(|d| d.state.eq_ignore_ascii_case("merged"));
        let merged_in_threads = !incoming.repository.is_empty()
            && known_merged_in_threads
                .contains(&(incoming.repository.to_ascii_lowercase(), incoming.number));
        if merged_in_detail || merged_in_threads || known_merged_globally {
            incoming.state = "merged".to_owned();
            incoming.is_draft = false;
            incoming.merge_queue = None;
            incoming.auto_merge_enabled = Some(false);
            incoming.auto_merge_method = None;
            incoming.rebase_required = None;
            return;
        }
    }

    if let Some(prev) = existing
        && is_stale_pr_update(&prev.state, &prev.updated_at, &incoming.state, &incoming.updated_at)
    {
        incoming.state = prev.state.clone();
        incoming.is_draft = prev.is_draft;
        if !prev.title.is_empty() {
            incoming.title = prev.title.clone();
        }
        if !prev.url.is_empty() {
            incoming.url = prev.url.clone();
        }
        if !prev.head_branch.is_empty() {
            incoming.head_branch = prev.head_branch.clone();
        }
        if !prev.base_branch.is_empty() {
            incoming.base_branch = prev.base_branch.clone();
        }
        if !prev.mergeability.is_empty() {
            incoming.mergeability = prev.mergeability.clone();
        }
        incoming.review_decision = prev.review_decision.clone();
        if prev.checks_state.is_some() {
            incoming.checks_state = prev.checks_state.clone();
        }
        incoming.rebase_required = prev.rebase_required;
        incoming.auto_merge_enabled = prev.auto_merge_enabled;
        incoming.auto_merge_method = prev.auto_merge_method.clone();
        incoming.merge_queue = prev.merge_queue.clone();
        if !prev.created_at.is_empty() {
            incoming.created_at = prev.created_at.clone();
        }
        if !prev.updated_at.is_empty() {
            incoming.updated_at = prev.updated_at.clone();
        }
        if prev.additions > 0 || prev.deletions > 0 {
            incoming.additions = prev.additions;
            incoming.deletions = prev.deletions;
        }
        return;
    }

    if !incoming.state.eq_ignore_ascii_case("open") {
        incoming.merge_queue = None;
        incoming.auto_merge_enabled = Some(false);
        incoming.auto_merge_method = None;
        incoming.rebase_required = None;
        return;
    }

    let detail_open = cached_detail.filter(|d| d.state.eq_ignore_ascii_case("open"));
    let explicitly_disarmed = existing.is_some_and(|e| e.auto_merge_enabled == Some(false));

    if incoming.merge_queue.is_none() {
        incoming.merge_queue = existing
            .and_then(|e| e.merge_queue.clone())
            .or_else(|| {
                (!explicitly_disarmed)
                    .then(|| detail_open.and_then(|d| d.merge_queue.clone().map(Box::new)))
                    .flatten()
            });
    }
    if incoming.auto_merge_enabled.is_none() {
        incoming.auto_merge_enabled = existing
            .and_then(|e| e.auto_merge_enabled)
            .or_else(|| detail_open.and_then(|d| d.auto_merge_enabled));
    }
    if incoming.auto_merge_method.is_none() && incoming.auto_merge_enabled != Some(false) {
        incoming.auto_merge_method = existing
            .and_then(|e| e.auto_merge_method.clone())
            .or_else(|| {
                (!explicitly_disarmed)
                    .then(|| detail_open.and_then(|d| d.auto_merge_method.clone()))
                    .flatten()
            });
    }
    if incoming.rebase_required.is_none() {
        incoming.rebase_required = existing
            .and_then(|e| e.rebase_required)
            .or_else(|| {
                detail_open.and_then(|d| {
                    d.rebase_required.or_else(|| {
                        d.base_comparison
                            .as_deref()
                            .is_some_and(|c| c.eq_ignore_ascii_case("behind"))
                            .then_some(true)
                    })
                })
            });
    }
    if !crate::protocol::pr_mergeability_is_known(Some(&incoming.mergeability))
        && let Some(known) = existing
            .map(|e| e.mergeability.as_str())
            .filter(|m| crate::protocol::pr_mergeability_is_known(Some(m)))
            .or_else(|| {
                detail_open.and_then(|d| {
                    crate::protocol::pr_mergeability_is_known(Some(&d.mergeability))
                        .then_some(d.mergeability.as_str())
                        .or_else(|| {
                            d.merge_state_status
                                .as_deref()
                                .filter(|s| crate::protocol::pr_mergeability_is_known(Some(s)))
                        })
                })
            })
    {
        incoming.mergeability = known.to_owned();
    }
    if incoming.created_at.is_empty()
        && let Some(ts) = existing
            .map(|e| e.created_at.as_str())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                cached_detail
                    .map(|d| d.created_at.as_str())
                    .filter(|t| !t.is_empty())
            })
    {
        incoming.created_at = ts.to_owned();
    }
    if incoming.checks_state.is_none()
        && let Some(prev) = existing
        && prev.updated_at == incoming.updated_at
    {
        incoming.checks_state = prev.checks_state.clone();
    }
}

pub(super) fn collect_merged_thread_pr_keys(
    threads: &[ThreadShell],
    archived: &[ThreadShell],
) -> HashSet<(String, u64)> {
    let mut out = HashSet::new();
    for thr in threads.iter().chain(archived.iter()) {
        for link in &thr.pull_requests {
            if link.number > 0
                && !link.repository.is_empty()
                && link
                    .snapshot
                    .as_deref()
                    .and_then(|s| s.state.as_deref())
                    .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            {
                out.insert((link.repository.to_ascii_lowercase(), link.number));
            }
        }
    }
    out
}

/// Prevents a stale server thread snapshot from regressing a PR link already known to be
/// `"merged"` back to `"open"` or `"closed"`.
pub(super) fn preserve_merged_pr_links(
    prev: &[crate::protocol::ThreadPullRequestLink],
    next: &mut [crate::protocol::ThreadPullRequestLink],
) {
    if prev.is_empty() || next.is_empty() {
        return;
    }
    for link in next {
        if link
            .snapshot
            .as_deref()
            .and_then(|s| s.state.as_deref())
            .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
        {
            continue;
        }
        let Some(prev_snap) = prev
            .iter()
            .find(|p| {
                p.number == link.number
                    && (p.repository.is_empty()
                        || link.repository.is_empty()
                        || p.repository.eq_ignore_ascii_case(&link.repository))
            })
            .and_then(|p| p.snapshot.as_deref())
            .filter(|s| {
                s.state
                    .as_deref()
                    .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            })
        else {
            continue;
        };
        let snap = link.snapshot.get_or_insert_with(Default::default);
        snap.state = Some("merged".to_owned());
        snap.is_draft = Some(false);
        if snap.title.as_deref().is_none_or(|t| t.trim().is_empty())
            && prev_snap.title.is_some()
        {
            snap.title = prev_snap.title.clone();
        }
    }
}

/// Returns true when a server `ThreadShell` update indicates the thread's conversation timeline
/// changed (new items, new run, completion, pending request, or runtime status shift).
fn thread_shell_timeline_changed(prev: &ThreadShell, next: &ThreadShell) -> bool {
    let prev_msg = prev
        .latest_visible_message
        .as_deref()
        .map(|m| (m.role.as_str(), m.text.as_str(), m.updated_at.as_str()));
    let next_msg = next
        .latest_visible_message
        .as_deref()
        .map(|m| (m.role.as_str(), m.text.as_str(), m.updated_at.as_str()));
    let prev_req = prev
        .pending_runtime_request
        .as_deref()
        .map(|r| (r.request_id.as_str(), r.request_kind.as_deref()));
    let next_req = next
        .pending_runtime_request
        .as_deref()
        .map(|r| (r.request_id.as_str(), r.request_kind.as_deref()));
    prev.item_count != next.item_count
        || prev.visible_item_count != next.visible_item_count
        || prev.latest_run_id != next.latest_run_id
        || prev.active_run_id != next.active_run_id
        || prev.latest_run_started_at != next.latest_run_started_at
        || prev.latest_run_completed_at != next.latest_run_completed_at
        || prev.latest_user_message_at != next.latest_user_message_at
        || prev_msg != next_msg
        || prev_req != next_req
        || prev.status != next.status
        || prev.last_error != next.last_error
}

/// Mirrors `t3code`'s `isStalePullRequestReply`: a merged PR never regresses to open/closed, a
/// merged reply always supersedes a non-merged state, and an answer with a strictly older
/// `updated_at` timestamp never overwrites fresher client state.
pub(super) fn is_stale_pr_update(
    shown_state: &str,
    shown_updated_at: &str,
    incoming_state: &str,
    incoming_updated_at: &str,
) -> bool {
    if shown_state.eq_ignore_ascii_case("merged") && !incoming_state.eq_ignore_ascii_case("merged") {
        return true;
    }
    if incoming_state.eq_ignore_ascii_case("merged") && !shown_state.eq_ignore_ascii_case("merged") {
        return false;
    }
    if let (Some(shown_ts), Some(incoming_ts)) = (
        crate::protocol::parse_iso8601_utc_secs(shown_updated_at),
        crate::protocol::parse_iso8601_utc_secs(incoming_updated_at),
    ) && incoming_ts != shown_ts
    {
        return incoming_ts < shown_ts;
    }
    false
}

impl AppState {
    pub(super) fn handle_browser_download_saved(
        &mut self,
        to: std::path::PathBuf,
        result: Result<(), String>,
        quarantined: bool,
    ) {
        match result {
            Ok(()) if quarantined => self.set_notice_banner(format!("Saved {}", to.display())),
            // Not a notice, which goes away by itself before the file is opened.
            Ok(()) => self.set_error_banner(format!(
                "Saved {} without macOS quarantine, which this disk doesn’t support. Gatekeeper \
                 won’t check the file, so open it only if you trust the site it came from.",
                to.display()
            )),
            Err(why) => self.set_error_banner(why),
        }
    }
}
