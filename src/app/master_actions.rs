#![forbid(unsafe_code)]

//! Phase 2 inline cross-server actions for the Master Control Center:
//! - Inline verified approval decisions across focused and pooled servers (`decide_inline_approval`)
//! - Inline user-input answers across focused and pooled servers (`choose_inline_answer`,
//!   `submit_inline_user_input`)
//! - Direct 0-token worker replies & run-verified steering (`send_master_direct_reply`)
//! - Cross-server plan implementation, settle/snooze, stop, open, and peer-link-validated
//!   "Ask Master" context attachment.

use rune::Tx;
use uuid::Uuid;

use super::master_feed::{MasterComposerMode, norm_env_id};
use super::requests::QuestionDraft;
use super::{AppState, WorkspaceTab};
use crate::client::{ClientCommand, ComposerKind, MessageDraft, RuntimeKey, RuntimeResponse};
use crate::protocol::{
    ChatAttachmentSummary, ThreadShell, TimelineItem, is_runtime_request_pending, single_line_title,
};

impl AppState {
    /// Looks up a pending runtime request item (`ApprovalRequest`, `UserInputRequest`, etc.)
    /// across both `timelines` and `cached_thread_pages` for any environment (focused or pooled),
    /// rejecting stale projections, dismissed requests, or mismatched shell request IDs.
    pub fn pending_request_in_env(&self, env_id: &str, key: &RuntimeKey) -> Option<&TimelineItem> {
        let env = norm_env_id(env_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let (is_stale, is_dismissed) = if is_focused {
            (false, self.runtime_requests.dismissed.contains(key))
        } else {
            let other = self.other_servers.get(&env)?;
            (
                other.live.stale_timeline_threads.contains(&key.thread_id),
                other.live.runtime_requests.dismissed.contains(key),
            )
        };
        if is_stale || is_dismissed {
            return None;
        }
        let thread = self.thread_in_env(&env, &key.thread_id)?;
        if let Some(expected) = thread
            .pending_runtime_request
            .as_ref()
            .map(|r| r.request_id.as_str())
            .filter(|id| !id.is_empty())
            && expected != key.request_id
        {
            return None;
        }
        let slice = self.timeline_slice_in_env(&env, &key.thread_id);
        slice.iter().find(|item| match item {
            TimelineItem::ApprovalRequest(req) => {
                req.request_id == key.request_id && is_runtime_request_pending(&req.status)
            }
            TimelineItem::UserInputRequest {
                request_id, status, ..
            } => request_id == &key.request_id && is_runtime_request_pending(status),
            TimelineItem::SecretRequest(req) => {
                req.id == key.request_id && is_runtime_request_pending(&req.status)
            }
            _ => false,
        })
    }

    pub fn can_offer_approval_in_env(
        &self,
        env_id: &str,
        item: &TimelineItem,
        decision: &str,
    ) -> bool {
        let TimelineItem::ApprovalRequest(req) = item else {
            return false;
        };
        let env = norm_env_id(env_id);
        let can_settings = if norm_env_id(&self.environment.environment_id) == env {
            self.can("settings:write")
        } else {
            self.other_servers.get(&env).is_some_and(|o| {
                o.can_organize()
                    && (!o.auth.authenticated || o.auth.grants_scope("settings:write"))
            })
        };
        match &req.options {
            None => matches!(decision, "accept" | "acceptForSession" | "decline"),
            Some(options) => options.iter().any(|option| {
                option.decision == decision
                    && (option.scope.as_deref() != Some("project") || can_settings)
            }),
        }
    }

    /// Commits an inline approval decision from the Master Needs You rail on either the focused
    /// environment or a live pooled `OtherServer` without switching servers or closing popouts.
    ///
    /// Preserves all r3 approval safety invariants:
    /// - Revalidates live reachability & operate permissions
    /// - Revalidates that the thread is still waiting and the request is still pending
    /// - Strictly compares `req.prompt == reviewed_prompt` so a changed prompt is never approved
    /// - Rejects `accept*` when `item.missing_command()` is true
    pub fn decide_inline_approval(
        &mut self,
        env_id: &str,
        key: RuntimeKey,
        decision: &str,
        reviewed_prompt: &str,
    ) {
        let env = norm_env_id(env_id);
        if !self.can_respond_in_env(&env) {
            self.set_error_banner("You don't have permission to respond on this server.");
            return;
        }
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let already_sending = if is_focused {
            self.runtime_requests.sending.contains_key(&key)
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(|o| o.live.runtime_requests.sending.contains_key(&key))
        };
        if already_sending {
            return;
        }
        let thread_waiting = self
            .thread_in_env(&env, &key.thread_id)
            .is_some_and(ThreadShell::is_waiting_on_user);
        if !thread_waiting {
            self.set_error_banner("This request was already resolved.");
            self.master_feed.bump();
            return;
        }
        let Some(item @ TimelineItem::ApprovalRequest(req)) =
            self.pending_request_in_env(&env, &key)
        else {
            self.enqueue_master_waiting_prefetch(&env, &key.thread_id);
            self.set_error_banner("Reloading request details. Review again.");
            return;
        };
        if req.prompt != reviewed_prompt
            || !self.can_offer_approval_in_env(&env, item, decision)
            || (item.missing_command() && decision.starts_with("accept"))
        {
            self.set_error_banner("The request changed. Review it again.");
            self.master_feed.bump();
            return;
        }
        let status = match decision {
            "accept" => "Approved",
            "acceptForSession" => "Allowed for session",
            "decline" => "Declined",
            "cancel" => "Cancelled",
            "acceptAlways" => "Always allowed",
            _ => return,
        };
        let stable = format!("{env}/{}/{}", key.thread_id, key.request_id);
        self.master_feed.expanded_approvals.remove(&stable);
        self.master_feed.collapsed_approvals.remove(&stable);
        self.dispatch_runtime_response_in_env(
            &env,
            key,
            RuntimeResponse::Decision(decision.to_owned()),
            status,
        );
    }

    /// Chooses an option on an inline UserInputRequest card on any connected server.
    pub fn choose_inline_answer(
        &mut self,
        env_id: &str,
        key: RuntimeKey,
        question_id: String,
        value: String,
        multiple: bool,
    ) {
        let env = norm_env_id(env_id);
        if !self.can_respond_in_env(&env) {
            return;
        }
        if norm_env_id(&self.environment.environment_id) == env {
            self.choose_answer(key, question_id, value, multiple);
            self.master_feed.bump();
            return;
        }
        if let Some(other) = self.other_servers.get_mut_pub(&env) {
            if other.live.runtime_requests.sending.contains_key(&key) {
                return;
            }
            let entry = other
                .live
                .runtime_requests
                .drafts
                .entry(key)
                .or_default()
                .entry(question_id)
                .or_insert_with(|| QuestionDraft::Selected(Vec::new()));
            if multiple && let QuestionDraft::Selected(values) = entry {
                if let Some(i) = values.iter().position(|v| v == &value) {
                    values.remove(i);
                } else {
                    values.push(value);
                }
            } else {
                *entry = QuestionDraft::Selected(vec![value]);
            }
            self.master_feed.bump();
        }
    }

    /// One-click select + submit for single-question, single-select inline question chips.
    pub fn answer_single_inline_question(
        &mut self,
        env_id: &str,
        key: RuntimeKey,
        question_id: String,
        value: String,
    ) {
        self.choose_inline_answer(env_id, key.clone(), question_id, value, false);
        self.submit_inline_user_input(env_id, key);
    }

    /// Submits staged answers for an inline UserInputRequest on either focused or pooled server.
    pub fn submit_inline_user_input(&mut self, env_id: &str, key: RuntimeKey) {
        let env = norm_env_id(env_id);
        if !self.can_respond_in_env(&env) {
            return;
        }
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let already_sending = if is_focused {
            self.runtime_requests.sending.contains_key(&key)
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(|o| o.live.runtime_requests.sending.contains_key(&key))
        };
        if already_sending {
            return;
        }
        let Some(TimelineItem::UserInputRequest {
            questions,
            response_mode,
            ..
        }) = self.pending_request_in_env(&env, &key).cloned()
        else {
            return;
        };
        let answers = if is_focused {
            self.runtime_requests.answers(&key, &questions)
        } else {
            self.other_servers
                .get(&env)
                .and_then(|o| o.live.runtime_requests.answers(&key, &questions))
        };
        let Some(answers) = answers else {
            return;
        };
        let message_mode = response_mode.as_deref() == Some("message");
        let model_selection = if message_mode {
            self.thread_in_env(&env, &key.thread_id)
                .map(|t| (*t.model_selection).clone())
                .filter(|m| !m.model.trim().is_empty())
        } else {
            None
        };
        self.dispatch_runtime_response_in_env(
            &env,
            key,
            RuntimeResponse::Answers {
                answers,
                model_selection,
            },
            "Answered",
        );
    }

    /// Shared dispatch for focused & pooled runtime request answers.
    pub(super) fn dispatch_runtime_response_in_env(
        &mut self,
        env_id: &str,
        key: RuntimeKey,
        response: RuntimeResponse,
        status: &'static str,
    ) {
        let env = norm_env_id(env_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused {
            if let Some(bridge) = &self.bridge {
                if !bridge.try_send(ClientCommand::RespondRuntime {
                    key: key.clone(),
                    response,
                }) {
                    self.set_error_banner("Could not send response. Reconnect and try again.");
                    return;
                }
                self.runtime_requests.sending.insert(key, status);
            } else {
                // Demo / fixture mode without live worker.
                self.runtime_requests.sending.insert(key.clone(), status);
                self.finish_runtime_response(&key, Ok(()));
            }
            self.master_feed.bump();
            return;
        }
        let sent = self.send_to_env(
            &env,
            ClientCommand::RespondRuntime {
                key: key.clone(),
                response,
            },
        );
        if sent {
            if let Some(other) = self.other_servers.get_mut_pub(&env) {
                other.live.runtime_requests.sending.insert(key, status);
            }
            self.master_feed.bump();
        } else {
            self.set_error_banner(format!("{} is offline.", self.env_label_for(&env)));
        }
    }

    /// Reconciles `ClientEvent::RuntimeResponseFinished` for a pooled `OtherServer`.
    pub(super) fn finish_remote_runtime_response(
        &mut self,
        env_id: &str,
        key: &RuntimeKey,
        result: Result<(), String>,
    ) {
        let env = norm_env_id(env_id);
        let Some(other) = self.other_servers.get_mut_pub(&env) else {
            return;
        };
        let Some(label) = other.live.runtime_requests.sending.remove(key) else {
            return;
        };
        let server_label = other.label.clone();
        if let Err(err) = result {
            self.set_error_banner(format!("{server_label}: response failed: {err}"));
            self.master_feed.bump();
            return;
        }
        if label == "dismissed" {
            other.live.runtime_requests.dismissed.insert(key.clone());
        }
        other.live.runtime_requests.clear_request(key);
        super::requests::clear_secret_inputs_in_maps(
            &mut other.live.secret_inputs,
            &mut other.live.secret_field_inputs,
            &mut self.secret_revealed_fields,
            &key.request_id,
        );
        let mut notice = label;
        let mut update_items = |items: &mut [TimelineItem]| {
            for item in items {
                let status = match item {
                    TimelineItem::ApprovalRequest(req) if req.request_id == key.request_id => {
                        &mut req.status
                    }
                    TimelineItem::UserInputRequest {
                        request_id, status, ..
                    } if request_id == &key.request_id => status,
                    TimelineItem::SecretRequest(req) if req.id == key.request_id => {
                        notice = if label == "saved" {
                            "Secret submitted securely"
                        } else {
                            "Secret request declined"
                        };
                        &mut req.status
                    }
                    TimelineItem::FeedbackRequest { id, status, .. } if id == &key.request_id => {
                        notice =
                            if label == "sent" { "Feedback sent" } else { "Feedback declined" };
                        status
                    }
                    TimelineItem::LinkRequest(req) if req.id == key.request_id => {
                        notice = "Link request declined";
                        &mut req.status
                    }
                    TimelineItem::HandoffRequest { id, status, .. } if id == &key.request_id => {
                        notice = "Handoff request declined";
                        status
                    }
                    _ => continue,
                };
                if is_runtime_request_pending(status) {
                    *status = label.to_owned();
                }
            }
        };
        if let Some(items) = other.live.timelines.get_mut(&key.thread_id) {
            update_items(items.as_mut_slice());
        }
        if let Some(page) = other.live.cached_thread_pages.get_mut(&key.thread_id) {
            let mut next = (**page).clone();
            update_items(&mut next.items);
            *page = std::sync::Arc::new(next);
        }
        if let Some(thr) = other.threads.iter_mut().find(|t| t.id == key.thread_id)
            && thr
                .pending_runtime_request
                .as_ref()
                .is_some_and(|r| r.request_id == key.request_id)
        {
            thr.pending_runtime_request = None;
            if thr.status == "waiting" {
                thr.status = "idle".to_owned();
            }
        }
        self.set_notice_banner(format!("{notice} · {server_label}"));
        self.master_feed.bump();
    }

    /// Sends a direct 0-token follow-up (or run-verified steer) to any work thread on any server
    /// from Master's `↪ Reply` composer mode without going through the Master LLM.
    #[cfg(test)]
    pub fn send_master_direct_reply(
        &mut self,
        env_id: &str,
        thread_id: &str,
        raw_text: String,
        attachments: Vec<ChatAttachmentSummary>,
        captured_run_id: Option<&str>,
        steer: bool,
    ) -> bool {
        self.send_master_direct_reply_inner(
            env_id,
            thread_id,
            raw_text,
            attachments,
            Vec::new(),
            captured_run_id,
            steer,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_master_direct_reply_inner(
        &mut self,
        env_id: &str,
        thread_id: &str,
        raw_text: String,
        attachments: Vec<ChatAttachmentSummary>,
        attached_threads: Vec<(String, String, String)>,
        captured_run_id: Option<&str>,
        steer: bool,
        reset_composer_mode: bool,
    ) -> bool {
        let text = raw_text.trim().to_owned();
        if text.is_empty() && attachments.is_empty() {
            return false;
        }
        let env = norm_env_id(env_id);
        if !self.can_operate_in_env(&env) {
            self.set_error_banner(format!(
                "Cannot send to {} right now.",
                self.env_label_for(&env)
            ));
            return false;
        }
        let Some(thr) = self.thread_in_env(&env, thread_id).cloned() else {
            self.set_error_banner("That thread is no longer available.");
            return false;
        };

        // Explicit Steer vs Queue safety invariant:
        // - Steer verifies the captured active run is still running so we never start a new turn.
        // - Non-steer ("Queue after run") while an active run exists MUST explicitly pass
        //   `dispatch_mode: Some("queue")` because `None` defaults to steer in the worker!
        let live_run = thr.active_run_id.as_deref();
        let (dispatch_mode, target_run_id) = if steer {
            if captured_run_id.is_some() && live_run != captured_run_id {
                self.set_error_banner(
                    "That run already finished. Send again as a normal reply if you still want to follow up.",
                );
                if let MasterComposerMode::ReplyThread(ref mut target) = self.master_feed.composer_mode
                {
                    target.steer = false;
                    target.active_run_id = live_run.map(str::to_owned);
                }
                self.master_feed.bump();
                return false;
            }
            if let Some(run_id) = live_run {
                (Some("steer".to_owned()), Some(run_id.to_owned()))
            } else {
                (None, None)
            }
        } else if live_run.is_some() {
            (Some("queue".to_owned()), None)
        } else {
            (None, None)
        };

        let authorized_context: Vec<(String, String, String)> = attached_threads
            .into_iter()
            .filter(|(aenv, _, _)| self.is_env_peer_linked_to(&env, aenv))
            .collect();

        let message_id = Uuid::new_v4().to_string();
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let model_selection = Some(thr.model_selection.clone());
        let draft = MessageDraft {
            composer: ComposerKind::Main,
            text: text.clone(),
            attachments: attachments.clone(),
            context_threads: authorized_context,
            fresh_context: false,
        };
        let cmd = ClientCommand::SendMessage {
            thread_id: thread_id.to_owned(),
            message_id: message_id.clone(),
            draft: Box::new(draft),
            model_selection,
            title_seed: None,
            dispatch_mode,
            target_run_id,
        };
        let sent = if is_focused {
            if let Some(bridge) = &self.bridge {
                bridge.try_send(cmd)
            } else {
                // Demo/fixture mode
                let local = Self::local_user_message(message_id, text, attachments);
                self.timelines
                    .entry(thread_id.to_owned())
                    .or_default()
                    .push(local);
                true
            }
        } else {
            self.send_to_env(&env, cmd)
        };
        if !sent {
            self.set_error_banner(format!("{} is offline.", self.env_label_for(&env)));
            return false;
        }
        let title = single_line_title(&thr.title);
        if reset_composer_mode {
            self.master_feed.composer_mode = MasterComposerMode::Master;
            self.master_feed.frozen_visible_refs = None;
        }
        self.set_notice_banner(format!(
            "{} “{title}”",
            if steer {
                "Steered"
            } else if live_run.is_some() {
                "Queued reply for"
            } else {
                "Replied to"
            }
        ));
        self.master_feed.bump();
        true
    }

    /// Implements a proposed plan directly from a Master `PlanReady` card across focused or
    /// pooled servers without disrupting the user's active composer mode.
    pub fn implement_plan_from_master(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        if !self.can_respond_in_env(&env) {
            return;
        }
        if !self
            .thread_in_env(&env, thread_id)
            .is_some_and(ThreadShell::has_actionable_plan)
        {
            return;
        }
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused && self.timelines.contains_key(thread_id) {
            let plan_id = self
                .timelines
                .get(thread_id)
                .and_then(|items| {
                    items.iter().rev().find_map(|item| match item {
                        TimelineItem::ProposedPlan {
                            id,
                            streaming: false,
                            ..
                        } => Some(id.clone()),
                        _ => None,
                    })
                });
            if let Some(pid) = plan_id {
                self.implement_proposed_plan(thread_id, &pid);
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.has_actionable_proposed_plan = Some(false);
                }
                self.master_feed.bump();
                return;
            }
        }
        // Fallback when plan timeline isn't hydrated in `self.timelines` or lives on a pooled server:
        // switch thread out of plan mode and dispatch the implementation instruction.
        if !self.send_to_env(
            &env,
            ClientCommand::SetThreadInteractionMode {
                thread_id: thread_id.to_owned(),
                interaction_mode: "default".to_owned(),
            },
        ) {
            self.set_error_banner(format!("{} is offline.", self.env_label_for(&env)));
            return;
        }
        let dispatched = self.send_master_direct_reply_inner(
            &env,
            thread_id,
            "Proceed with implementing the proposed plan above.".to_owned(),
            Vec::new(),
            Vec::new(),
            None,
            false,
            false,
        );
        if dispatched {
            if is_focused {
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.has_actionable_proposed_plan = Some(false);
                }
            } else if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(t) = other.threads.iter_mut().find(|t| t.id == thread_id)
            {
                t.has_actionable_proposed_plan = Some(false);
            }
            self.master_feed.bump();
        }
    }

    /// Settles a thread on any connected environment directly from a Master stream card.
    pub fn settle_from_master(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.set_thread_settled(thread_id, true);
        } else {
            self.settle_thread_elsewhere(&env, thread_id, true);
        }
        self.master_feed.bump();
    }

    /// Unsettles a settled thread directly from Master (e.g. inline Undo).
    pub fn unsettle_from_master(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.set_thread_settled(thread_id, false);
        } else {
            self.settle_thread_elsewhere(&env, thread_id, false);
        }
        self.master_feed.bump();
    }

    /// Stops a busy thread directly from Master's Working popover or Failed/Blocked card.
    pub fn stop_thread_from_master(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.stop_thread_by_id(thread_id);
        } else {
            let _ = self.send_to_env(&env, ClientCommand::StopThread(thread_id.to_owned()));
        }
        self.master_feed.bump();
    }

    /// Opens a work thread on either the focused server or a pooled server in `WorkspaceTab::Chat`.
    pub fn open_thread_from_master(&mut self, env_id: &str, thread_id: &str, tx: &mut Tx) {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.open_listed_thread(thread_id);
        } else if self.focus_environment(&env, Some(thread_id.to_owned())) {
            self.switch_tab(WorkspaceTab::Chat);
        } else {
            self.open_thread_elsewhere(&env, thread_id);
        }
        self.apply_pending_layout_effects(tx);
    }

    /// Attaches a stream card's thread to the Master composer after validating peer-link trust
    /// when the thread lives on a different server from the pinned Home Master.
    pub fn ask_master_about_thread(&mut self, env_id: &str, thread_id: &str, title: String) {
        let env = norm_env_id(env_id);
        if !self.is_env_peer_linked_to_home(&env) {
            let remote_lbl = self.env_label_for(&env);
            let home_lbl = self.env_label_for(&self.home_master_env_id());
            self.set_error_banner(format!(
                "{remote_lbl} is not peer-linked to your Home Master ({home_lbl}). Link the servers in Settings → Environments before sharing foreign thread context."
            ));
            return;
        }
        self.master_feed.composer_mode = MasterComposerMode::Master;
        if !self
            .master
            .attached_threads
            .iter()
            .any(|(e, t, _)| norm_env_id(e) == env && t == thread_id)
        {
            self.master
                .attached_threads
                .push((env, thread_id.to_owned(), title));
        }
        self.master.input.focused = true;
        self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
        self.master_feed.bump();
    }

    /// Attaches all finished threads from a `ThreadGroup` batch card to the Master composer.
    pub fn ask_master_about_batch(&mut self, env_id: &str, group_id: &str) {
        let env = norm_env_id(env_id);
        if !self.is_env_peer_linked_to_home(&env) {
            let remote_lbl = self.env_label_for(&env);
            let home_lbl = self.env_label_for(&self.home_master_env_id());
            self.set_error_banner(format!(
                "{remote_lbl} is not peer-linked to your Home Master ({home_lbl})."
            ));
            return;
        }
        let members: Vec<(String, String)> = self
            .threads_in_env(&env)
            .iter()
            .filter(|t| {
                t.deleted_at.is_none()
                    && t.group.as_deref().is_some_and(|g| g.id == group_id)
            })
            .map(|t| (t.id.clone(), single_line_title(&t.title)))
            .collect();
        for (tid, title) in members {
            self.ask_master_about_thread(&env, &tid, title);
        }
    }

    /// Shared eligibility predicate for "Settle done" on a `ThreadGroup` batch card (excludes
    /// running, waiting, failed, and unreviewed plan-ready threads).
    pub(crate) fn is_batch_member_settleable(t: &ThreadShell) -> bool {
        t.deleted_at.is_none()
            && !t.is_settled()
            && !t.is_archived()
            && !t.is_working_or_waiting()
            && !t.needs_attention()
            && !t.has_actionable_plan()
    }

    /// Settles all cleanly finished, non-failed, non-waiting members of a `ThreadGroup` batch card.
    pub fn settle_batch_done(&mut self, env_id: &str, group_id: &str) {
        let env = norm_env_id(env_id);
        let done_ids: Vec<String> = self
            .threads_in_env(&env)
            .iter()
            .filter(|t| {
                Self::is_batch_member_settleable(t)
                    && t.group.as_deref().is_some_and(|g| g.id == group_id)
            })
            .map(|t| t.id.clone())
            .collect();
        for tid in done_ids {
            self.settle_from_master(&env, &tid);
        }
    }

    pub fn threads_in_env(&self, env_id: &str) -> &[ThreadShell] {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.threads.as_slice()
        } else {
            self.other_servers
                .get(&env)
                .map(|o| o.threads.as_slice())
                .unwrap_or(&[])
        }
    }
}
