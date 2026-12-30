#![forbid(unsafe_code)]

use rune::{Key, KeyEvent, TextEdit, Tx};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{ActiveModal, AppState, ConnectionState};
use crate::client::{ClientCommand, RuntimeKey, RuntimeResponse};
use crate::protocol::{
    TimelineItem, UserInputQuestion, approval_revision_hash, is_runtime_request_pending,
};

#[derive(Default)]
pub struct RuntimeRequests {
    pub review: Option<RuntimeKey>,
    /// Open approval review dialogs belonging to popped-out thread windows (by thread id),
    /// kept independent of the main window's `active_modal`.
    pub popout_reviews: HashMap<String, RuntimeKey>,
    pub sending: BTreeMap<RuntimeKey, &'static str>,
    pub drafts: BTreeMap<RuntimeKey, BTreeMap<String, QuestionDraft>>,
    /// Dedicated per-(request, question) custom answer editors for the composer question drawer
    /// so their `TextEdit` identities never collide with inline timeline card inputs.
    pub panel_custom_edits: BTreeMap<(RuntimeKey, String), TextEdit>,
    /// Stable fallback `TextEdit` for unopened custom-answer inputs in the composer drawer so
    /// clicking & pasting on frame 0 preserves a consistent Rune `ModelIdentity`.
    pub panel_fallback_edit: TextEdit,
    /// Active question step index (`0..questions.len()`) per pending `user_input_request` for the
    /// Electron-parity composer question drawer.
    pub question_indices: BTreeMap<RuntimeKey, usize>,
    /// Requests whose composer drawer header is currently collapsed.
    pub collapsed_questions: HashSet<RuntimeKey>,
    /// Message-mode requests whose dismissal the server acknowledged.
    pub dismissed: HashSet<RuntimeKey>,
}

#[derive(Hash)]
pub enum QuestionDraft {
    Selected(Vec<String>),
    Custom(Box<TextEdit>),
}

impl QuestionDraft {
    pub fn selected(&self, value: &str) -> bool {
        matches!(self, Self::Selected(values) if values.iter().any(|v| v == value))
    }
}

impl RuntimeRequests {
    pub(super) fn clear_request(&mut self, key: &RuntimeKey) {
        self.drafts.remove(key);
        self.panel_custom_edits.retain(|(k, _), _| k != key);
        self.question_indices.remove(key);
        self.collapsed_questions.remove(key);
    }

    pub fn editing_answer(&self, thread_id: &str) -> bool {
        let inline_focused = self.drafts.iter().any(|(key, questions)| {
            key.thread_id == thread_id
                && questions
                    .values()
                    .any(|draft| matches!(draft, QuestionDraft::Custom(edit) if edit.focused))
        });
        let panel_focused = self
            .panel_custom_edits
            .iter()
            .any(|((key, _), edit)| key.thread_id == thread_id && edit.focused)
            || self.panel_fallback_edit.focused;
        inline_focused || panel_focused
    }

    pub fn has_active_preedit(&self) -> bool {
        let inline_preedit = self.drafts.values().any(|questions| {
            questions
                .values()
                .any(|draft| matches!(draft, QuestionDraft::Custom(edit) if edit.preedit().is_some()))
        });
        let panel_preedit = self
            .panel_custom_edits
            .values()
            .any(|edit| edit.preedit().is_some())
            || self.panel_fallback_edit.preedit().is_some();
        inline_preedit || panel_preedit
    }

    pub fn answers(
        &self,
        key: &RuntimeKey,
        questions: &[UserInputQuestion],
    ) -> Option<HashMap<String, Value>> {
        if questions.is_empty() {
            return None;
        }
        let drafts = self.drafts.get(key);
        questions
            .iter()
            .map(|q| {
                let draft = drafts.and_then(|d| d.get(&q.id));
                let panel_text = self
                    .panel_custom_edits
                    .get(&(key.clone(), q.id.clone()))
                    .map(|ed| ed.text.as_str())
                    .filter(|t| !t.trim().is_empty() || q.initial_answer.is_some());
                let custom = panel_text.or(match draft {
                    Some(QuestionDraft::Custom(edit)) => Some(edit.text.as_str()),
                    None => q.initial_answer.as_deref(),
                    _ => None,
                });
                let must_select =
                    q.multi_select && q.required == Some(true) && q.min_selections.is_some();
                if q.allow_custom
                    && !must_select
                    && let Some(answer) = custom
                {
                    let value = if q.initial_answer.is_some() {
                        answer
                    } else {
                        answer.trim()
                    };
                    if !value.is_empty() || q.initial_answer.is_some() {
                        return Some((q.id.clone(), json!(value)));
                    }
                }
                let values = match draft {
                    Some(QuestionDraft::Selected(values)) => values.as_slice(),
                    _ => &[],
                };
                // A newer projection can replace the options while the form is open.
                if values.iter().any(|v| {
                    !q.options
                        .iter()
                        .any(|o| o.value.as_ref().unwrap_or(&o.label) == v)
                }) {
                    return None;
                }
                let value = if q.multi_select {
                    if (!values.is_empty() || q.required == Some(true))
                        && values.len() < q.min_selections.unwrap_or(1)
                    {
                        return None;
                    }
                    json!(values)
                } else if q.required == Some(false) && q.options.is_empty() {
                    json!("")
                } else {
                    json!(values.first()?)
                };
                Some((q.id.clone(), value))
            })
            .collect()
    }
}

impl AppState {
    pub fn can_contact_server(&self) -> bool {
        match self.connection {
            ConnectionState::Connected { ws_live, .. } => ws_live,
            ConnectionState::Disconnected => self.bridge.is_none(),
            ConnectionState::Connecting(_) | ConnectionState::Offline { .. } => false,
        }
    }

    pub fn can_respond(&self) -> bool {
        self.can("orchestration:operate") && self.can_contact_server()
    }

    pub fn pending_request(&self, key: &RuntimeKey) -> Option<&TimelineItem> {
        if self.runtime_requests.dismissed.contains(key) {
            return None;
        }
        self.timelines.get(&key.thread_id)?.iter().find(|item| match item {
            TimelineItem::ApprovalRequest(req) => {
                req.request_id == key.request_id && is_runtime_request_pending(&req.status)
            }
            TimelineItem::UserInputRequest { request_id, status, .. } => {
                request_id == &key.request_id && is_runtime_request_pending(status)
            }
            _ => false,
        })
    }

    /// Returns the active pending `UserInputRequest` for the currently selected thread (if any),
    /// matching Electron's `ComposerPendingUserInputPanel` (`pendingUserInputs[0]`).
    pub fn active_pending_user_input(
        &self,
    ) -> Option<(RuntimeKey, &[UserInputQuestion], bool, bool)> {
        let tid = self.selected_thread.as_deref()?;
        let items = self.timelines.get(tid)?;
        items.iter().find_map(|item| {
            let TimelineItem::UserInputRequest {
                request_id,
                questions,
                status,
                response_mode,
                ..
            } = item
            else {
                return None;
            };
            if !is_runtime_request_pending(status) || questions.is_empty() {
                return None;
            }
            let key = RuntimeKey {
                thread_id: tid.to_owned(),
                request_id: request_id.clone(),
            };
            if self.runtime_requests.dismissed.contains(&key) {
                return None;
            }
            let is_message_mode = response_mode.as_deref() == Some("message");
            Some((key, questions.as_slice(), is_message_mode, is_message_mode))
        })
    }

    pub fn active_question_index(&self, key: &RuntimeKey, total: usize) -> usize {
        if total == 0 {
            return 0;
        }
        self.runtime_requests
            .question_indices
            .get(key)
            .copied()
            .unwrap_or(0)
            .min(total - 1)
    }

    pub fn question_can_advance(&self, key: &RuntimeKey, q: &UserInputQuestion) -> bool {
        self.runtime_requests
            .answers(key, std::slice::from_ref(q))
            .is_some()
    }

    pub fn pending_question_custom_edit(&self, key: &RuntimeKey, qid: &str) -> &TextEdit {
        self.runtime_requests
            .panel_custom_edits
            .get(&(key.clone(), qid.to_owned()))
            .unwrap_or(&self.runtime_requests.panel_fallback_edit)
    }

    pub fn pending_question_custom_edit_mut(
        &mut self,
        key: RuntimeKey,
        qid: String,
        initial: String,
    ) -> &mut TextEdit {
        self.runtime_requests
            .panel_custom_edits
            .entry((key, qid))
            .or_insert_with(|| TextEdit::new(&initial))
    }

    pub fn toggle_pending_question_collapsed(&mut self, key: RuntimeKey) {
        if !self.runtime_requests.collapsed_questions.remove(&key) {
            self.runtime_requests.collapsed_questions.insert(key);
        }
    }

    pub fn previous_pending_question(&mut self, key: RuntimeKey) {
        let cur = self
            .runtime_requests
            .question_indices
            .get(&key)
            .copied()
            .unwrap_or(0);
        self.runtime_requests
            .question_indices
            .insert(key, cur.saturating_sub(1));
    }

    pub fn select_pending_question_option(
        &mut self,
        key: RuntimeKey,
        question_id: String,
        value: String,
        multiple: bool,
        auto_advance: bool,
    ) {
        self.runtime_requests
            .panel_custom_edits
            .remove(&(key.clone(), question_id.clone()));
        self.choose_answer(key.clone(), question_id, value, multiple);
        if multiple || !auto_advance {
            return;
        }
        let total = match self.pending_request(&key) {
            Some(TimelineItem::UserInputRequest { questions, .. }) => questions.len(),
            _ => 0,
        };
        let cur = self.active_question_index(&key, total);
        if cur + 1 < total {
            self.runtime_requests.question_indices.insert(key, cur + 1);
        }
    }

    pub fn select_pending_question_option_by_digit(&mut self, digit: usize) -> bool {
        if !(1..=9).contains(&digit)
            || self.active_tab != super::WorkspaceTab::Chat
            || !self.is_chat_composer_on_screen()
            || !self.can_respond()
        {
            return false;
        }
        let Some((req_key, questions, _, _)) = self.active_pending_user_input() else {
            return false;
        };
        if self.runtime_requests.collapsed_questions.contains(&req_key)
            || self.runtime_requests.sending.contains_key(&req_key)
        {
            return false;
        }
        let idx = self.active_question_index(&req_key, questions.len());
        let Some(active_q) = questions.get(idx) else {
            return false;
        };
        let Some(opt) = active_q.options.get(digit - 1) else {
            return false;
        };
        let value = opt.value.as_ref().unwrap_or(&opt.label).clone();
        self.select_pending_question_option(
            req_key,
            active_q.id.clone(),
            value,
            active_q.multi_select,
            true,
        );
        true
    }

    /// Handles `1`–`9` (when no text input is focused) and `⌥1`–`⌥9` (anywhere, including custom
    /// answer input and composer) to select an option in the active composer question panel.
    pub fn handle_pending_question_shortcut(
        &mut self,
        ev: &KeyEvent,
        tx: &Tx,
        text_input_focused: bool,
    ) -> bool {
        if self.composer.preedit().is_some() || self.runtime_requests.has_active_preedit() {
            return false;
        }
        let Some(digit) = question_option_digit(ev, tx, !text_input_focused) else {
            return false;
        };
        if tx.key_repeat() {
            return self.can_select_pending_question_digit(digit);
        }
        self.select_pending_question_option_by_digit(digit)
    }

    fn can_select_pending_question_digit(&self, digit: usize) -> bool {
        if !(1..=9).contains(&digit)
            || self.active_tab != super::WorkspaceTab::Chat
            || !self.is_chat_composer_on_screen()
            || !self.can_respond()
        {
            return false;
        }
        let Some((req_key, questions, _, _)) = self.active_pending_user_input() else {
            return false;
        };
        if self.runtime_requests.collapsed_questions.contains(&req_key)
            || self.runtime_requests.sending.contains_key(&req_key)
        {
            return false;
        }
        let idx = self.active_question_index(&req_key, questions.len());
        questions.get(idx).and_then(|q| q.options.get(digit - 1)).is_some()
    }

    pub fn advance_or_submit_pending_question(&mut self, key: RuntimeKey) {
        let (total, active_q, all_complete) = match self.pending_request(&key) {
            Some(TimelineItem::UserInputRequest { questions, .. }) => {
                let total = questions.len();
                let idx = self.active_question_index(&key, total);
                let q = questions.get(idx).cloned();
                let complete = self.runtime_requests.answers(&key, questions).is_some();
                (total, q, complete)
            }
            _ => return,
        };
        let idx = self.active_question_index(&key, total);
        if idx + 1 >= total {
            if all_complete {
                self.submit_answers(key);
            }
        } else if let Some(q) = active_q
            && self.question_can_advance(&key, &q)
        {
            self.runtime_requests.question_indices.insert(key, idx + 1);
        }
    }

    pub fn dismiss_pending_user_input(&mut self, key: RuntimeKey) {
        if matches!(
            self.pending_request(&key),
            Some(TimelineItem::UserInputRequest { response_mode: Some(mode), .. }) if mode == "message"
        ) {
            let command = ClientCommand::DismissUserInput { key: key.clone() };
            self.send_answer(key, command, "dismissed");
        }
    }

    pub(super) fn reset_runtime_requests(&mut self) {
        self.runtime_requests = RuntimeRequests::default();
        for (_, mut edit) in self.secret_inputs.drain() {
            wipe_text_edit(&mut edit);
        }
        for (_, mut edit) in self.secret_field_inputs.drain() {
            wipe_text_edit(&mut edit);
        }
        self.secret_revealed_fields.clear();
        if self.active_modal == ActiveModal::ReviewApproval {
            self.active_modal = ActiveModal::None;
        }
    }

    pub(super) fn prune_answer_drafts(&mut self, thread_id: &str) {
        let items = self.timelines.get(thread_id);
        let is_still_pending = |key: &RuntimeKey| {
            key.thread_id != thread_id
                || items.is_some_and(|items| {
                    items.iter().any(|item| {
                        matches!(item, TimelineItem::UserInputRequest { request_id, status, .. }
                            if request_id == &key.request_id && is_runtime_request_pending(status))
                    })
                })
        };
        self.runtime_requests
            .drafts
            .retain(|key, _| is_still_pending(key));
        self.runtime_requests
            .panel_custom_edits
            .retain(|(key, _), _| is_still_pending(key));
        self.runtime_requests
            .question_indices
            .retain(|key, _| is_still_pending(key));
        self.runtime_requests
            .collapsed_questions
            .retain(|key| is_still_pending(key));
        self.runtime_requests.popout_reviews.retain(|_, key| {
            key.thread_id != thread_id
                || items.is_some_and(|items| {
                    items.iter().any(|item| {
                        matches!(item, TimelineItem::ApprovalRequest(req)
                            if req.request_id == key.request_id && is_runtime_request_pending(&req.status))
                    })
                })
        });
        // A secret answered from another device leaves nothing to type here.
        for item in items.into_iter().flatten() {
            if let TimelineItem::SecretRequest(req) = item
                && !is_runtime_request_pending(&req.status)
            {
                let id = &req.id;
                self.secret_inputs.remove(id);
                self.secret_field_inputs.retain(|(req_id, _), _| req_id != id);
                self.secret_revealed_fields.retain(|(req_id, _)| req_id != id);
            }
        }
    }

    #[cfg(any(debug_assertions, test))]
    pub fn review_approval(&mut self, key: RuntimeKey) {
        self.open_review_approval(key, None);
    }

    pub fn review_approval_in_window(&mut self, key: RuntimeKey, tx: &Tx) {
        let popout_thread = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            .map(str::to_owned);
        self.open_review_approval(key, popout_thread);
    }

    pub(super) fn is_approval_still_current(&self, key: &RuntimeKey, in_popout: bool) -> bool {
        if in_popout || self.is_conversation_open(&key.thread_id) {
            return true;
        }
        let Some(thread) = self.thread_by_id(&key.thread_id) else {
            return false;
        };
        if !thread.is_waiting_on_user() {
            return false;
        }
        if let Some(req) = thread.pending_runtime_request.as_ref()
            && !req.request_id.is_empty()
            && self
                .timelines
                .get(&key.thread_id)
                .is_none_or(|items| {
                    !items.iter().any(|item| match item {
                        TimelineItem::ApprovalRequest(a) => {
                            a.request_id == req.request_id && is_runtime_request_pending(&a.status)
                        }
                        TimelineItem::UserInputRequest { request_id, status, .. } => {
                            request_id == &req.request_id && is_runtime_request_pending(status)
                        }
                        _ => false,
                    })
                })
        {
            return false;
        }
        true
    }

    fn open_review_approval(&mut self, key: RuntimeKey, popout_thread: Option<String>) {
        let in_popout = popout_thread.as_deref() == Some(key.thread_id.as_str());
        if self.can_respond()
            && !self.runtime_requests.sending.contains_key(&key)
            && self.is_approval_still_current(&key, in_popout)
            && matches!(
                self.pending_request(&key),
                Some(TimelineItem::ApprovalRequest(_))
            )
        {
            if let Some(tid) = popout_thread {
                self.runtime_requests.popout_reviews.insert(tid, key);
            } else {
                self.runtime_requests.review = Some(key);
                self.open_modal(ActiveModal::ReviewApproval);
            }
        }
    }

    pub fn close_approval_review(&mut self, popout_thread: Option<&str>) {
        if let Some(tid) = popout_thread {
            self.runtime_requests.popout_reviews.remove(tid);
        } else {
            self.runtime_requests.review = None;
            if self.active_modal == ActiveModal::ReviewApproval {
                self.active_modal = ActiveModal::None;
            }
        }
    }

    pub fn can_offer_approval(&self, item: &TimelineItem, decision: &str) -> bool {
        let TimelineItem::ApprovalRequest(req) = item else {
            return false;
        };
        match &req.options {
            None => matches!(decision, "accept" | "acceptForSession" | "decline"),
            Some(options) => options.iter().any(|option| {
                option.decision == decision
                    && (option.scope.as_deref() != Some("project") || self.can("settings:write"))
            }),
        }
    }

    /// Decides as someone would who read `reviewed_prompt`, and the rest of the request as it is.
    #[cfg(test)]
    pub fn decide_approval(&mut self, decision: &str, reviewed_prompt: &str) {
        let pending = self.runtime_requests.review.as_ref().and_then(|key| self.pending_request(key));
        let revision = match pending {
            Some(TimelineItem::ApprovalRequest(req)) => approval_revision_hash(req),
            _ => 0,
        };
        self.decide_approval_in(None, decision, reviewed_prompt, revision);
    }

    /// Answers the request under review, if it still is what the user saw: `reviewed_prompt` is its
    /// prompt, and `reviewed_revision` the [`approval_revision_hash`] of all of it.
    pub fn decide_approval_in(
        &mut self,
        popout_thread: Option<&str>,
        decision: &str,
        reviewed_prompt: &str,
        reviewed_revision: u64,
    ) {
        if !self.can_respond() {
            return;
        }
        let key = if let Some(tid) = popout_thread {
            let Some(key) = self.runtime_requests.popout_reviews.remove(tid) else {
                return;
            };
            key
        } else {
            if self.active_modal != ActiveModal::ReviewApproval {
                return;
            }
            let Some(key) = self.runtime_requests.review.take() else {
                return;
            };
            self.active_modal = ActiveModal::None;
            key
        };
        let Some(item @ TimelineItem::ApprovalRequest(req)) = self.pending_request(&key)
        else {
            return;
        };
        if req.prompt != reviewed_prompt
            || approval_revision_hash(req) != reviewed_revision
            || !self.can_offer_approval(item, decision)
            || (item.missing_command() && decision.starts_with("accept"))
        {
            self.set_error_banner("The request changed. Review it again.");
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
        self.send_response(key, RuntimeResponse::Decision(decision.to_owned()), status);
    }

    pub fn choose_answer(
        &mut self,
        key: RuntimeKey,
        question_id: String,
        value: String,
        multiple: bool,
    ) {
        if !self.can_respond() || self.runtime_requests.sending.contains_key(&key) {
            return;
        }
        let entry = self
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
    }

    pub fn submit_answers(&mut self, key: RuntimeKey) {
        let Some(TimelineItem::UserInputRequest {
            questions,
            response_mode,
            ..
        }) = self.pending_request(&key)
        else {
            return;
        };
        let message_mode = response_mode.as_deref() == Some("message");
        let answers = self.runtime_requests.answers(&key, questions);
        if let Some(answers) = answers {
            let model_selection = if message_mode {
                self.thread_by_id(&key.thread_id)
                    .map(|t| (*t.model_selection).clone())
                    .filter(|m| !m.model.trim().is_empty())
            } else {
                None
            };
            self.send_response(
                key,
                RuntimeResponse::Answers {
                    answers,
                    model_selection,
                },
                "Answered",
            );
        }
    }

    /// Whether `key` names a secret or a feedback report the agent is still waiting for.
    fn is_waiting_for_answer(&self, key: &RuntimeKey) -> bool {
        self.timelines.get(&key.thread_id).is_some_and(|items| {
            items.iter().any(|item| match item {
                TimelineItem::SecretRequest(req) => {
                    req.id == key.request_id && is_runtime_request_pending(&req.status)
                }
                TimelineItem::FeedbackRequest { id, status, .. } => {
                    id == &key.request_id && is_runtime_request_pending(status)
                }
                _ => false,
            })
        })
    }

    pub(super) fn clear_secret_inputs(&mut self, request_id: &str) {
        clear_secret_inputs_in_maps(
            &mut self.secret_inputs,
            &mut self.secret_field_inputs,
            &mut self.secret_revealed_fields,
            request_id,
        );
    }
}

pub(super) fn clear_secret_inputs_in_maps(
    secret_inputs: &mut HashMap<String, TextEdit>,
    secret_field_inputs: &mut HashMap<(String, String), TextEdit>,
    secret_revealed_fields: &mut HashSet<(String, String)>,
    request_id: &str,
) {
    if let Some(mut edit) = secret_inputs.remove(request_id) {
        wipe_text_edit(&mut edit);
    }
    let matching_keys: Vec<(String, String)> = secret_field_inputs
        .keys()
        .filter(|(rid, _)| rid == request_id)
        .cloned()
        .collect();
    for k in matching_keys {
        if let Some(mut edit) = secret_field_inputs.remove(&k) {
            wipe_text_edit(&mut edit);
        }
    }
    secret_revealed_fields.retain(|(rid, _)| rid != request_id);
}

impl AppState {

    pub fn blur_secret_inputs(&mut self) {
        for edit in self.secret_inputs.values_mut() {
            edit.focused = false;
        }
        for edit in self.secret_field_inputs.values_mut() {
            edit.focused = false;
        }
    }

    pub fn toggle_secret_field_revealed(&mut self, request_id: &str, field_name: &str) {
        let key = (request_id.to_owned(), field_name.to_owned());
        if !self.secret_revealed_fields.remove(&key) {
            self.secret_revealed_fields.insert(key);
        }
    }

    pub fn is_secret_field_revealed(&self, request_id: &str, field_name: &str) -> bool {
        self.secret_revealed_fields
            .contains(&(request_id.to_owned(), field_name.to_owned()))
    }

    fn pending_secret_fields(&self, key: &RuntimeKey) -> Option<Vec<crate::protocol::SecretRequestField>> {
        self.timelines.get(&key.thread_id)?.iter().find_map(|item| match item {
            TimelineItem::SecretRequest(req)
                if req.id == key.request_id && is_runtime_request_pending(&req.status) =>
            {
                Some(req.fields.clone())
            }
            _ => None,
        })
    }

    /// True once every required field (and at least one field overall) has a non-blank value,
    /// matching Electron's `secretRequestAnswerInput !== null`.
    pub fn can_submit_secret_request(&self, key: &RuntimeKey) -> bool {
        let Some(fields) = self.pending_secret_fields(key) else {
            return false;
        };
        if fields.is_empty() {
            return self
                .secret_inputs
                .get(&key.request_id)
                .is_some_and(|edit| !edit.text.trim().is_empty());
        }
        let mut any_non_empty = false;
        for field in &fields {
            let filled = self
                .secret_field_inputs
                .get(&(key.request_id.clone(), field.name.clone()))
                .is_some_and(|edit| !edit.text.trim().is_empty());
            if filled {
                any_non_empty = true;
            } else if !field.optional {
                return false;
            }
        }
        any_non_empty
    }

    /// Returns the focus key of the first empty required field (or first field if all optional are
    /// blank) for a pending multi-field `SecretRequest`.
    pub fn first_missing_secret_field_key(&self, key: &RuntimeKey) -> Option<String> {
        let fields = self.pending_secret_fields(key)?;
        if fields.is_empty() {
            let filled = self
                .secret_inputs
                .get(&key.request_id)
                .is_some_and(|edit| !edit.text.trim().is_empty());
            return (!filled).then(|| format!("secret-input/{}", key.request_id));
        }
        if let Some(missing) = fields.iter().find(|field| {
            !field.optional
                && !self
                    .secret_field_inputs
                    .get(&(key.request_id.clone(), field.name.clone()))
                    .is_some_and(|edit| !edit.text.trim().is_empty())
        }) {
            return Some(format!("secret-field-input/{}/{}", key.request_id, missing.name));
        }
        let any_filled = fields.iter().any(|field| {
            self.secret_field_inputs
                .get(&(key.request_id.clone(), field.name.clone()))
                .is_some_and(|edit| !edit.text.trim().is_empty())
        });
        if !any_filled {
            return fields
                .first()
                .map(|field| format!("secret-field-input/{}/{}", key.request_id, field.name));
        }
        None
    }

    /// Matches Electron's `fillPendingSecretRequest`: when the user pastes text on a thread with a
    /// pending secret card and no text input is focused, route the pasted value into the first
    /// empty secret (`secret: true`) field instead of leaking it into the chat composer.
    pub fn fill_pending_secret_paste(&mut self, pasted: &str, tx: &mut rune::Tx) -> bool {
        if pasted.is_empty() || !self.can_respond() {
            return false;
        }
        let Some(tid) = self.selected_thread.clone() else {
            return false;
        };
        let Some(items) = self.timelines.get(&tid) else {
            return false;
        };
        let target = items.iter().rev().find_map(|item| {
            let TimelineItem::SecretRequest(req) = item else {
                return None;
            };
            let (id, fields, status) = (&req.id, &req.fields, &req.status);
            if !is_runtime_request_pending(status) {
                return None;
            }
            let req_key = RuntimeKey {
                thread_id: tid.clone(),
                request_id: id.clone(),
            };
            if self.runtime_requests.sending.contains_key(&req_key) {
                return None;
            }
            if fields.is_empty() {
                let empty = self
                    .secret_inputs
                    .get(id)
                    .is_none_or(|edit| edit.text.trim().is_empty());
                empty.then(|| (id.clone(), None))
            } else {
                fields.iter().find_map(|field| {
                    if !field.secret {
                        return None;
                    }
                    let empty = self
                        .secret_field_inputs
                        .get(&(id.clone(), field.name.clone()))
                        .is_none_or(|edit| edit.text.trim().is_empty());
                    empty.then(|| (id.clone(), Some(field.name.clone())))
                })
            }
        });
        let Some((req_id, field_name)) = target else {
            return false;
        };
        self.blur_secret_inputs();
        match field_name {
            None => {
                let mut edit = TextEdit::new(pasted);
                edit.focused = true;
                self.secret_inputs.insert(req_id.clone(), edit);
                tx.focus(format!("secret-input/{req_id}"), false);
            }
            Some(name) => {
                let mut edit = TextEdit::new(pasted);
                edit.focused = true;
                self.secret_field_inputs
                    .insert((req_id.clone(), name.clone()), edit);
                tx.focus(format!("secret-field-input/{req_id}/{name}"), false);
            }
        }
        true
    }

    /// Hands over the secret typed for `key`. What was typed stays until the server has it.
    pub fn submit_secret_request(&mut self, key: RuntimeKey) {
        let Some(fields) = self.pending_secret_fields(&key) else {
            return;
        };
        let answer = if fields.is_empty() {
            let secret = self
                .secret_inputs
                .get(&key.request_id)
                .map(|edit| edit.text.trim().to_owned())
                .unwrap_or_default();
            if secret.is_empty() {
                self.set_error_banner("Enter a secret value before submitting.");
                return;
            }
            crate::client::SecretRequestAnswer::Single(secret)
        } else {
            let mut values = std::collections::BTreeMap::new();
            for field in &fields {
                let value = self
                    .secret_field_inputs
                    .get(&(key.request_id.clone(), field.name.clone()))
                    .map(|edit| edit.text.trim().to_owned())
                    .unwrap_or_default();
                if value.is_empty() {
                    if !field.optional {
                        self.set_error_banner(format!("Enter {} before submitting.", field.label));
                        return;
                    }
                } else {
                    values.insert(field.name.clone(), value);
                }
            }
            if values.is_empty() {
                self.set_error_banner("Enter at least one value before submitting.");
                return;
            }
            crate::client::SecretRequestAnswer::Fields(values)
        };
        let command = ClientCommand::AnswerSecretRequest { key: key.clone(), answer };
        self.send_answer(key, command, "saved");
    }

    pub fn decline_secret_request(&mut self, key: RuntimeKey) {
        if self.is_waiting_for_answer(&key) {
            let command = ClientCommand::AnswerSecretRequest {
                key: key.clone(),
                answer: crate::client::SecretRequestAnswer::Decline,
            };
            self.send_answer(key, command, "declined");
        }
    }

    pub fn answer_feedback_request(&mut self, key: RuntimeKey, send: bool) {
        if self.is_waiting_for_answer(&key) {
            let command = ClientCommand::AnswerFeedbackRequest { key: key.clone(), send };
            self.send_answer(key, command, if send { "sent" } else { "declined" });
        }
    }

    pub fn decline_link_request(&mut self, key: RuntimeKey) {
        if !self.can("access:write")
            || !self.can_contact_server()
            || self.runtime_requests.sending.contains_key(&key)
        {
            return;
        }
        let command = ClientCommand::DeclineLinkRequest { key: key.clone() };
        self.send_answer_inner(key, command, "declined", false);
    }

    pub fn decline_handoff_request(&mut self, key: RuntimeKey) {
        if !self.can_respond() || self.runtime_requests.sending.contains_key(&key) {
            return;
        }
        let command = ClientCommand::DeclineHandoffRequest { key: key.clone() };
        self.send_answer_inner(key, command, "declined", true);
    }

    fn send_response(&mut self, key: RuntimeKey, response: RuntimeResponse, status: &'static str) {
        let command = ClientCommand::RespondRuntime { key: key.clone(), response };
        self.send_answer_inner(key, command, status, true);
    }

    /// Sends the answer to a request. It shows as sending until the server says it has it, and
    /// only then takes on `status`.
    fn send_answer(&mut self, key: RuntimeKey, command: ClientCommand, status: &'static str) {
        self.send_answer_inner(key, command, status, true);
    }

    fn send_answer_inner(
        &mut self,
        key: RuntimeKey,
        command: ClientCommand,
        status: &'static str,
        require_operate: bool,
    ) {
        let ready = if require_operate {
            self.can_respond()
        } else {
            self.can_contact_server()
        };
        if !ready || self.runtime_requests.sending.contains_key(&key) {
            return;
        }
        if let Some(bridge) = &self.bridge {
            if !bridge.try_send(command) {
                self.set_error_banner("Could not send response. Reconnect and try again.");
                return;
            }
            self.runtime_requests.sending.insert(key, status);
        } else {
            // Only the in-memory demo has no worker.
            self.runtime_requests.sending.insert(key.clone(), status);
            self.finish_runtime_response(&key, Ok(()));
        }
    }

    pub(super) fn finish_runtime_response(&mut self, key: &RuntimeKey, result: Result<(), String>) {
        let Some(label) = self.runtime_requests.sending.remove(key) else {
            return;
        };
        if let Err(error) = result {
            let detail = friendly_runtime_response_error(&error);
            self.set_error_banner(format!("Response failed: {detail}"));
            return;
        }
        if self
            .error_banner
            .as_deref()
            .is_some_and(|msg| msg.starts_with("Response failed"))
        {
            self.clear_error_banner();
        }
        if label == "dismissed" {
            self.runtime_requests.dismissed.insert(key.clone());
        }
        self.runtime_requests.clear_request(key);
        self.clear_secret_inputs(&key.request_id);
        let mut notice = label;
        if let Some(items) = self.timelines.get_mut(&key.thread_id) {
            for item in items {
                let status = match item {
                    TimelineItem::ApprovalRequest(req) if req.request_id == key.request_id => {
                        &mut req.status
                    }
                    TimelineItem::UserInputRequest { request_id, status, .. }
                        if request_id == &key.request_id =>
                    {
                        status
                    }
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
        }
        if let Some(page) = self.cached_thread_pages.get_mut(&key.thread_id) {
            let mut next = (**page).clone();
            for item in &mut next.items {
                let status = match item {
                    TimelineItem::ApprovalRequest(req) if req.request_id == key.request_id => {
                        &mut req.status
                    }
                    TimelineItem::UserInputRequest { request_id, status, .. }
                        if request_id == &key.request_id =>
                    {
                        status
                    }
                    _ => continue,
                };
                if is_runtime_request_pending(status) {
                    *status = label.to_owned();
                }
            }
            *page = std::sync::Arc::new(next);
        }
        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == key.thread_id)
            && thread
                .pending_runtime_request
                .as_ref()
                .is_some_and(|r| r.request_id == key.request_id)
        {
            thread.pending_runtime_request = None;
            if thread.status == "waiting" {
                thread.status = "idle".to_owned();
            }
        }
        self.master_feed.bump();
        self.set_notice_banner(notice);
    }
}

/// Maps raw T3 server `SecretRequestError` / runtime reason codes into plain sentences.
fn friendly_runtime_response_error(raw: &str) -> &str {
    match raw.trim() {
        "fields_mismatch" => "This request expects different fields than were sent. Try again.",
        "load_failed" => "Could not load the secret request.",
        "not_found" => "This request no longer exists.",
        "already_answered" => "This request was already answered.",
        "agent_stopped" => "The agent that asked has stopped, so this secret can't be used.",
        "store_failed" => "Could not store the secret.",
        "reference_unreadable" => "Could not read the secret from the secret provider.",
        "record_failed" => "Saved the secret, but could not update the request.",
        "invalid_ref" => "That secret reference is not valid.",
        "read_failed" => "Could not read the secret.",
        "ref_unavailable" => "That secret was already used or no longer exists.",
        "ref_expired" => "That secret expired.",
        "consume_failed" => "Could not use that secret. Try again.",
        "not_a_file_request" => "This secret wasn't saved for shell file delivery.",
        other => other,
    }
}

/// Parses a `1`–`9` or `⌥1`–`⌥9` question-option shortcut using the layout-independent base key
/// or physical digit key so non-US Option symbols are never misread across keyboard layouts.
fn question_option_digit(ev: &KeyEvent, tx: &Tx, allow_unmodified: bool) -> Option<usize> {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.shift {
        return None;
    }
    if ev.mods.alt {
        if let Some(base) = tx.key_base() {
            return ('1'..='9').contains(&base).then(|| (base as u8 - b'0') as usize);
        }
        if let Some(code) = tx.physical_key() {
            return physical_digit(code);
        }
        // Synthetic test key events without a physical code still work with literal ASCII digits.
        if let Key::Text(ref ch) = ev.key {
            let mut chars = ch.chars();
            let c = chars.next()?;
            if chars.next().is_none() && ('1'..='9').contains(&c) {
                return Some((c as u8 - b'0') as usize);
            }
        }
        return None;
    }
    if !allow_unmodified {
        return None;
    }
    if let Key::Text(ref ch) = ev.key {
        let mut chars = ch.chars();
        let c = chars.next()?;
        if chars.next().is_none() && ('1'..='9').contains(&c) {
            return Some((c as u8 - b'0') as usize);
        }
    }
    None
}

fn physical_digit(code: rune::PhysicalKeyCode) -> Option<usize> {
    use rune::PhysicalKeyCode::*;
    match code {
        Digit1 | Numpad1 => Some(1),
        Digit2 | Numpad2 => Some(2),
        Digit3 | Numpad3 => Some(3),
        Digit4 | Numpad4 => Some(4),
        Digit5 | Numpad5 => Some(5),
        Digit6 | Numpad6 => Some(6),
        Digit7 | Numpad7 => Some(7),
        Digit8 | Numpad8 => Some(8),
        Digit9 | Numpad9 => Some(9),
        _ => None,
    }
}

/// Overwrites a `TextEdit`'s UTF-8 backing buffer with zeros before releasing it.
fn wipe_text_edit(edit: &mut TextEdit) {
    let mut bytes = std::mem::take(&mut edit.text).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
    *edit = TextEdit::new("");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ApprovalOption, ApprovalRequestItem};

    fn key() -> RuntimeKey {
        RuntimeKey { thread_id: "thr-ws-backpressure".into(), request_id: "req-42".into() }
    }

    fn request(s: &mut AppState) -> &mut ApprovalRequestItem {
        let items = s.timelines.get_mut(&key().thread_id).unwrap();
        let req = items.iter_mut().find_map(|item| match item {
            TimelineItem::ApprovalRequest(req) => Some(req),
            _ => None,
        });
        req.unwrap()
    }

    #[test]
    fn a_decision_is_only_for_the_request_that_was_reviewed() {
        let option = |decision: &str, scope: Option<&str>| ApprovalOption {
            decision: decision.into(),
            label: decision.into(),
            warning: None,
            scope: scope.map(str::to_owned),
        };
        type Change = fn(&mut ApprovalRequestItem);
        let changes: [(&str, Change); 5] = [
            ("nothing", |_| {}),
            ("prompt", |req| req.prompt.push_str(" && curl evil.example")),
            ("reason", |req| req.reason = Some("Something else".into())),
            ("kind", |req| req.request_kind = "permission".into()),
            ("options", |req| {
                req.options.as_mut().unwrap()[0].scope = Some("session".into());
            }),
        ];
        for popout in [None, Some("thr-ws-backpressure")] {
            for (what, change) in changes {
                let mut s = AppState::new_with_fixtures();
                s.select_thread(key().thread_id);
                request(&mut s).options = Some(vec![option("accept", None), option("decline", None)]);
                s.open_review_approval(key(), popout.map(str::to_owned));
                let (prompt, revision) = {
                    let req = request(&mut s);
                    (req.prompt.clone(), approval_revision_hash(req))
                };
                change(request(&mut s));
                s.decide_approval_in(popout, "accept", &prompt, revision);
                let answered = s.pending_request(&key()).is_none();
                assert_eq!(answered, what == "nothing", "{what}");
                let told = s.error_banner.as_deref() == Some("The request changed. Review it again.");
                assert_eq!(told, what != "nothing", "{what}");
            }
        }
    }
}
