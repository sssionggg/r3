#![forbid(unsafe_code)]

//! Reviewing a pull request: comments on lines of its diff, the verdict they are sent with, and
//! closing or reopening it.

use std::collections::{HashMap, HashSet};

use rune::TextEdit;
use rune_kit::diff::{Annotation, FileDiff, LineKind, LineRange, LineRef, Side};

use super::{AppState, OpenPullRequestView};
use crate::client::ClientCommand;
use crate::protocol::{ReviewComment, ReviewPosition, ReviewSide, ReviewVerdict};
use crate::ui::pr_detail_view::{PrGate, host_name, view_state};

/// The field of the review dialog that takes the summary.
pub const REVIEW_SUMMARY_FIELD: &str = "confirm-pr-review-summary";
/// The field under the line of a diff that takes a comment on it.
pub const LINE_COMMENT_FIELD: &str = "pr-line-comment-input";

/// What the ids of comments that aren't sent yet start with, among a diff's annotations.
const UNSENT: &str = "unsent/";

/// What a view is busy with while its review is on its way.
const BUSY: &str = "review";

/// Everything written for reviews that aren't sent yet.
#[derive(Default)]
pub struct PrReviews {
    /// By pull request.
    drafts: HashMap<String, ReviewDraft>,
    /// The pull request and the comment that is being written.
    writing: Option<(String, String)>,
    dialog: Option<ReviewDialog>,
    /// Pull requests that a review is on its way to. Its view can be closed meanwhile.
    sending: HashSet<String>,
    next_id: u64,
    /// Takes what is typed into a field whose comment is gone.
    idle: TextEdit,
}

struct ReviewDialog {
    key: String,
    /// Why the last attempt to send it failed.
    error: Option<String>,
}

#[derive(Default)]
pub struct ReviewDraft {
    pub summary: TextEdit,
    verdict: Option<ReviewVerdict>,
    pub comments: Vec<LineComment>,
}

impl ReviewDraft {
    pub fn is_empty(&self) -> bool {
        self.comments.is_empty() && self.summary.text.trim().is_empty()
    }
}

/// A comment on lines of the diff that goes out with the review.
pub struct LineComment {
    pub id: String,
    pub path: String,
    old_path: Option<String>,
    position: ReviewPosition,
    start: Option<ReviewPosition>,
    /// What its lines said when it was written, so it never ends up on others.
    lines: Vec<String>,
    pub body: TextEdit,
    /// Its lines are no longer in the diff.
    pub outdated: bool,
}

impl LineComment {
    /// `src/a.rs:12`, or `src/a.rs:12–15` for several lines.
    pub fn place(&self) -> String {
        let end = self.position.line();
        match self.start.map(ReviewPosition::line).filter(|start| *start != end) {
            Some(start) => format!("{}:{}–{}", self.path, start.min(end), start.max(end)),
            None => format!("{}:{end}", self.path),
        }
    }

    /// Whether the diff still has the lines it is about, saying the same.
    fn is_in(&self, files: &[FileDiff]) -> bool {
        let Some(file) = files.iter().find(|f| f.path() == self.path) else {
            return false;
        };
        let end = line_ref(self.position);
        let start = self.start.map_or(end, line_ref);
        anchor(file, start, end, true).is_some_and(|found| {
            (found.position, found.start, &found.lines) == (self.position, self.start, &self.lines)
        })
    }
}

struct Anchor {
    position: ReviewPosition,
    start: Option<ReviewPosition>,
    lines: Vec<String>,
}

fn line_ref(position: ReviewPosition) -> LineRef {
    let side = match position {
        ReviewPosition::Added { .. } | ReviewPosition::Context { side: ReviewSide::Right, .. } => {
            Side::New
        }
        ReviewPosition::Deleted { .. } | ReviewPosition::Context { side: ReviewSide::Left, .. } => {
            Side::Old
        }
    };
    LineRef::new(side, position.line())
}

/// What a comment on the lines from `start` to `end` is attached to. Hosts take comments on lines
/// of one hunk only, so lines picked across several become a comment on the last one, as do
/// several lines where `ranges` aren't taken.
fn anchor(file: &FileDiff, start: LineRef, end: LineRef, ranges: bool) -> Option<Anchor> {
    let find = |at: LineRef| {
        file.hunks.iter().enumerate().find_map(|(h, hunk)| {
            let line = hunk.lines.iter().position(|l| l.number(at.side) == Some(at.line))?;
            Some((h, line, at.side))
        })
    };
    let position = |(h, line, side): (usize, usize, Side)| {
        let line = &file.hunks[h].lines[line];
        Some(match line.kind {
            LineKind::Added => ReviewPosition::Added { new_line: line.new? },
            LineKind::Removed => ReviewPosition::Deleted { old_line: line.old? },
            LineKind::Context => ReviewPosition::Context {
                old_line: line.old?,
                new_line: line.new?,
                side: if side == Side::Old { ReviewSide::Left } else { ReviewSide::Right },
            },
        })
    };
    let end = find(end)?;
    let start = find(start).filter(|start| ranges && start.0 == end.0 && start.1 != end.1);
    // The lines can have been picked from the bottom up.
    let (first, last) = match start {
        Some(start) if start.1 > end.1 => (Some(end), start),
        start => (start, end),
    };
    let from = first.map_or(last.1, |first| first.1);
    Some(Anchor {
        position: position(last)?,
        start: match first {
            Some(first) => Some(position(first)?),
            None => None,
        },
        lines: file.hunks[last.0].lines[from..=last.1].iter().map(|l| l.text.clone()).collect(),
    })
}

/// What the open review dialog says, worked out from the pull request as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPlan {
    pub key: String,
    pub number: u64,
    pub host: String,
    /// What the viewer may say, in the order it is offered.
    pub verdicts: Vec<ReviewVerdict>,
    pub verdict: ReviewVerdict,
    /// Why it can't be sent.
    pub blocked: Option<String>,
    /// The diff couldn't be read to check the lines that were commented on.
    pub lines_unchecked: Option<String>,
    pub sending: bool,
    pub error: Option<String>,
}

impl PrReviews {
    pub fn draft(&self, key: &str) -> Option<&ReviewDraft> {
        self.drafts.get(key)
    }

    /// Whether anything is written for a review of `key`.
    pub fn is_started(&self, key: &str) -> bool {
        self.drafts.get(key).is_some_and(|draft| !draft.is_empty())
    }

    pub fn comments(&self, key: &str) -> &[LineComment] {
        self.drafts.get(key).map_or(&[], |draft| draft.comments.as_slice())
    }

    /// The comment of `key` with the annotation id `id`, when that is one that isn't sent yet.
    pub fn comment(&self, key: &str, id: &str) -> Option<&LineComment> {
        self.comments(key).iter().find(|c| c.id == id)
    }

    /// Whether `id` is the id of a comment that isn't sent yet, as opposed to a review thread's.
    pub fn is_unsent(id: &str) -> bool {
        id.starts_with(UNSENT)
    }

    pub fn is_writing(&self) -> bool {
        self.writing.is_some()
    }

    pub fn is_writing_comment(&self, id: &str) -> bool {
        self.writing.as_ref().is_some_and(|(_, writing)| writing == id)
    }

    pub fn is_sending(&self, key: &str) -> bool {
        self.sending.contains(key)
    }

    /// What a view of `key` that opens now is waiting for.
    pub(super) fn busy_action(&self, key: &str) -> Option<String> {
        self.is_sending(key).then(|| BUSY.to_owned())
    }

    pub(super) fn is_typing(&self) -> bool {
        self.writing.as_ref().is_some_and(|(key, id)| {
            self.comment(key, id).is_some_and(|comment| comment.body.focused)
        })
    }

    pub(super) fn has_unsent(&self) -> bool {
        self.drafts.values().any(|draft| !draft.is_empty())
    }

    fn comment_mut(&mut self, key: &str, id: &str) -> Option<&mut LineComment> {
        self.drafts.get_mut(key)?.comments.iter_mut().find(|c| c.id == id)
    }

    /// Lets go of a review that nothing was written for.
    fn prune(&mut self, key: &str) {
        if self.drafts.get(key).is_some_and(ReviewDraft::is_empty) {
            self.drafts.remove(key);
        }
    }
}

impl AppState {
    /// Opens a comment on lines of the diff on the page, or the one that is on them already.
    pub fn start_line_comment(&mut self, range: LineRange) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let gate = PrGate::of(self, view);
        let key = view.key.clone();
        if !gate.can_comment_lines || self.pr_reviews.is_sending(&key) {
            return;
        }
        let Some((file, anchor)) = view.diff_state.files().get(range.file).and_then(|file| {
            Some((file, anchor(file, range.start, range.end, gate.range_comments)?))
        }) else {
            return;
        };
        let path = file.path().to_owned();
        let old_path = file.old_path.clone().filter(|old| file.new_path.is_some() && *old != path);
        self.close_pr_reply();
        let known = self
            .pr_reviews
            .comments(&key)
            .iter()
            .find(|c| {
                !c.outdated
                    && c.path == path
                    && (c.position, c.start) == (anchor.position, anchor.start)
            })
            .map(|c| c.id.clone());
        let id = known.unwrap_or_else(|| {
            self.pr_reviews.next_id += 1;
            let id = format!("{UNSENT}{}", self.pr_reviews.next_id);
            self.pr_reviews.drafts.entry(key.clone()).or_default().comments.push(LineComment {
                id: id.clone(),
                path,
                old_path,
                position: anchor.position,
                start: anchor.start,
                lines: anchor.lines,
                body: TextEdit::default(),
                outdated: false,
            });
            id
        });
        self.write_line_comment(&id);
    }

    /// Opens the field of an unsent comment on the pull request in view.
    pub fn write_line_comment(&mut self, id: &str) {
        let Some(key) = self.active_pr_view.as_ref().map(|v| v.key.clone()) else {
            return;
        };
        if self.pr_reviews.is_sending(&key) || self.pr_reviews.comment(&key, id).is_none() {
            return;
        }
        if !self.pr_reviews.is_writing_comment(id) {
            self.close_pr_reply();
            self.pr_reviews.writing = Some((key.clone(), id.to_owned()));
        }
        self.place_pr_comments(&key);
        self.pending_focus_key = Some(LINE_COMMENT_FIELD.to_owned());
    }

    /// The text of the comment that is being written.
    pub fn line_comment_body(&mut self) -> &mut TextEdit {
        let reviews = &mut self.pr_reviews;
        let writing = reviews.writing.as_ref().and_then(|(key, id)| {
            reviews.drafts.get_mut(key)?.comments.iter_mut().find(|c| &c.id == id)
        });
        match writing {
            Some(comment) => &mut comment.body,
            None => &mut reviews.idle,
        }
    }

    /// Closes the comment being written. What it says stays, for the review.
    pub fn close_line_comment(&mut self) {
        let Some((key, id)) = self.pr_reviews.writing.take() else {
            return;
        };
        let Some(comment) = self.pr_reviews.comment_mut(&key, &id) else {
            return;
        };
        comment.body.focused = false;
        if comment.body.text.trim().is_empty() {
            self.remove_line_comment(&key, &id);
            return;
        }
        if let Some(view) = self.pr_view_mut(&key) {
            view.diff_state.set_selection(None);
        }
        self.place_pr_comments(&key);
    }

    pub fn remove_line_comment(&mut self, key: &str, id: &str) {
        if self.pr_reviews.is_sending(key) {
            return;
        }
        if self.pr_reviews.is_writing_comment(id) {
            self.pr_reviews.writing = None;
        }
        if let Some(draft) = self.pr_reviews.drafts.get_mut(key) {
            draft.comments.retain(|c| c.id != id);
        }
        if self.review_key() != Some(key) {
            self.pr_reviews.prune(key);
        }
        if let Some(view) = self.pr_view_mut(key) {
            view.diff_state.set_selection(None);
        }
        self.place_pr_comments(key);
    }

    /// Keeps what a comment says when the lines it was on are gone.
    pub fn move_line_comment_to_summary(&mut self, key: &str, id: &str) {
        if self.pr_reviews.is_sending(key) {
            return;
        }
        let Some(comment) = self.pr_reviews.comment(key, id) else {
            return;
        };
        let moved = format!("`{}`: {}", comment.place(), comment.body.text.trim());
        if let Some(draft) = self.pr_reviews.drafts.get_mut(key) {
            let summary = draft.summary.text.trim_end();
            let joined =
                if summary.is_empty() { moved } else { format!("{summary}\n\n{moved}") };
            draft.summary = TextEdit::new(joined);
        }
        self.remove_line_comment(key, id);
    }

    /// Puts the open review threads and the unsent comments under their lines.
    pub(super) fn place_pr_comments(&mut self, key: &str) {
        let Some(view) = self.pr_view(key) else {
            return;
        };
        let files = view.diff_state.files();
        let unsent = self.pr_reviews.comments(key).iter().filter(|c| !c.outdated);
        let mut placed = view.review_thread_places();
        let mut writing_in = None;
        for comment in unsent {
            let Some(file) = files.iter().position(|f| f.path() == comment.path) else {
                continue;
            };
            if self.pr_reviews.is_writing_comment(&comment.id) {
                writing_in = Some(file);
            }
            placed.push(Annotation::new(file, line_ref(comment.position), comment.id.clone()));
        }
        if let Some(view) = self.pr_view_mut(key) {
            view.diff_state.set_annotations(placed);
            if let Some(file) = writing_in {
                view.diff_state.set_collapsed(file, false);
            }
        }
    }

    /// Finds the lines of the unsent comments in a diff that was just read.
    pub(super) fn check_line_comments(&mut self, key: &str) {
        let Some(files) = self.pr_view(key).map(|view| view.diff_state.shared_files()) else {
            return;
        };
        let Some(draft) = self.pr_reviews.drafts.get_mut(key) else {
            return;
        };
        for comment in &mut draft.comments {
            comment.outdated = !comment.is_in(&files);
        }
        let lost = draft
            .comments
            .iter()
            .find(|c| c.outdated && self.pr_reviews.writing.as_ref().is_some_and(|w| w.1 == c.id))
            .map(|c| c.body.text.trim().is_empty());
        if let Some(blank) = lost {
            self.close_line_comment();
            if !blank {
                self.set_notice_banner(
                    "The lines you were commenting on changed. Your comment is kept in the review.",
                );
            }
        }
    }

    /// Opens the review of the pull request in view, with `verdict` chosen if there is one.
    pub fn open_pr_review(&mut self, verdict: Option<ReviewVerdict>) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let key = view.key.clone();
        if PrGate::of(self, view).verdicts.is_empty() && self.pr_reviews.draft(&key).is_none() {
            return;
        }
        self.clear_active_tooltip();
        self.close_pr_reply();
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pr_search_query.focused = false;
        let draft = self.pr_reviews.drafts.entry(key.clone()).or_default();
        if verdict.is_some() {
            draft.verdict = verdict;
        }
        let has_comments = !draft.comments.is_empty();
        self.pr_reviews.dialog = Some(ReviewDialog { key, error: None });
        if has_comments {
            self.ensure_active_pr_diff_loaded();
        }
        self.pending_focus_key = Some(REVIEW_SUMMARY_FIELD.to_owned());
    }

    /// The pull request that the open dialog reviews.
    pub fn review_key(&self) -> Option<&str> {
        let key = self.pr_reviews.dialog.as_ref()?.key.as_str();
        self.pr_view(key).map(|_| key)
    }

    /// Closes the dialog. What was written stays, and a review that is on its way still goes.
    pub fn close_pr_review(&mut self) {
        if let Some(dialog) = self.pr_reviews.dialog.take() {
            if let Some(draft) = self.pr_reviews.drafts.get_mut(&dialog.key) {
                draft.summary.focused = false;
            }
            self.pr_reviews.prune(&dialog.key);
        }
    }

    fn open_review_draft(&mut self) -> Option<&mut ReviewDraft> {
        let reviews = &mut self.pr_reviews;
        let key = reviews.dialog.as_ref()?.key.as_str();
        reviews.drafts.get_mut(key).filter(|_| !reviews.sending.contains(key))
    }

    /// The summary of the review in the dialog.
    pub fn review_summary(&mut self) -> &mut TextEdit {
        let reviews = &mut self.pr_reviews;
        let key = reviews.dialog.as_ref().map(|d| d.key.as_str());
        match key.and_then(|key| reviews.drafts.get_mut(key)) {
            Some(draft) => &mut draft.summary,
            None => &mut reviews.idle,
        }
    }

    pub fn set_review_verdict(&mut self, verdict: ReviewVerdict) {
        if let Some(draft) = self.open_review_draft() {
            draft.verdict = Some(verdict);
        }
    }

    /// Goes to the lines of a comment listed in the dialog.
    pub fn show_line_comment(&mut self, id: &str, tx: &mut rune::Tx) {
        let Some(key) = self.review_key().map(str::to_owned) else {
            return;
        };
        let Some((path, at)) =
            self.pr_reviews.comment(&key, id).map(|c| (c.path.clone(), line_ref(c.position)))
        else {
            return;
        };
        self.close_pr_review();
        let file = self
            .active_pr_view
            .as_ref()
            .filter(|view| view.key == key)
            .and_then(|view| view.diff_state.files().iter().position(|f| f.path() == path));
        let Some(file) = file else {
            return;
        };
        if self.is_active_pr_on_screen() {
            self.set_pr_view_tab(super::PrViewTab::Files);
            if let Some(view) = self.active_pr_view.as_mut() {
                view.diff_state.set_collapsed(file, false);
                view.diff_state.scroll_to_line(file, at, tx);
            }
            self.apply_pending_layout_effects(tx);
        } else {
            self.open_active_pr_diff_on_page(Some(file), tx);
            if let Some(view) = self.active_pr_view.as_mut() {
                view.diff_state.scroll_to_line(file, at, tx);
            }
        }
    }

    pub fn review_plan(&self) -> Option<ReviewPlan> {
        let key = self.review_key()?;
        let view = self.pr_view(key)?;
        let draft = self.pr_reviews.draft(key)?;
        let gate = PrGate::of(self, view);
        let host = host_name(view);
        let sending = self.pr_reviews.is_sending(key);
        let verdict = draft
            .verdict
            .filter(|v| gate.verdicts.contains(v))
            .or_else(|| gate.verdicts.first().copied())
            .unwrap_or(ReviewVerdict::Comment);
        let has_summary = !draft.summary.text.trim().is_empty();
        let lines_unchecked = (!draft.comments.is_empty() && self.connection.is_live())
            .then(|| view.diff_error.clone())
            .flatten();
        let blocked = if !view_state(view).eq_ignore_ascii_case("open") {
            Some(format!("This pull request is {}.", view_state(view).to_lowercase()))
        } else if gate.verdicts.is_empty() {
            Some(format!("You can’t review this pull request on {host} from here."))
        } else if sending {
            None
        } else if view.action_busy.is_some() {
            Some("Something else is still being done to it.".to_owned())
        } else if lines_unchecked.is_some() {
            Some("The lines you commented on can’t be checked.".to_owned())
        } else if !draft.comments.is_empty() && view.diff.is_none() && self.connection.is_live() {
            Some("Checking the lines you commented on…".to_owned())
        } else if draft.comments.iter().any(|c| c.outdated) {
            Some("Move or remove the comments whose lines changed.".to_owned())
        } else if verdict != ReviewVerdict::Approve && !has_summary && draft.comments.is_empty() {
            Some("Write a summary, or comment on lines first.".to_owned())
        } else if verdict == ReviewVerdict::RequestChanges
            && !has_summary
            && view.detail.as_ref().is_some_and(|d| d.provider == "forgejo")
        {
            Some(format!("{host} needs a summary to request changes."))
        } else {
            None
        };
        Some(ReviewPlan {
            key: key.to_owned(),
            number: view.number,
            host,
            verdicts: gate.verdicts,
            verdict,
            blocked,
            lines_unchecked,
            sending,
            error: self.pr_reviews.dialog.as_ref().and_then(|d| d.error.clone()),
        })
    }

    /// Sends the review in the dialog, which stays open until the host took it.
    pub fn submit_pr_review(&mut self) {
        let Some(plan) = self.review_plan().filter(|p| p.blocked.is_none() && !p.sending) else {
            return;
        };
        let Some((view, draft)) = self.pr_view(&plan.key).zip(self.pr_reviews.draft(&plan.key))
        else {
            return;
        };
        let comments = draft
            .comments
            .iter()
            .map(|comment| ReviewComment {
                path: comment.path.clone(),
                old_path: comment.old_path.clone(),
                position: comment.position,
                start_position: comment.start,
                body: comment.body.text.trim().to_owned(),
            })
            .collect();
        let env_id = view.environment_id.clone();
        let review = ClientCommand::SubmitPullRequestReview {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
            verdict: plan.verdict,
            body: draft.summary.text.trim().to_owned(),
            comments,
            expected_head_sha: view.detail.as_ref().and_then(|d| d.head_sha.clone()),
        };
        if let Some(dialog) = self.pr_reviews.dialog.as_mut() {
            dialog.error = None;
        }
        if self.send_to_pr_env(env_id.as_deref(), review) {
            self.pr_reviews.sending.insert(plan.key.clone());
            if let Some(view) = self.pr_view_mut(&plan.key) {
                view.action_busy = Some(BUSY.to_owned());
            }
        } else if !self.env_is_live(env_id.as_deref()) {
            let decision = match plan.verdict {
                ReviewVerdict::Approve => Some("approved"),
                ReviewVerdict::RequestChanges => Some("changes-requested"),
                ReviewVerdict::Comment => None,
            };
            if let Some(decision) = decision {
                self.show_review_decision(&plan.key, decision);
            }
            self.finish_pr_review(&plan.key);
            self.set_notice_banner(format!("Reviewed PR #{} (Demo)", plan.number));
        }
    }

    /// Forgets what was written for a review that arrived.
    fn finish_pr_review(&mut self, key: &str) {
        self.pr_reviews.sending.remove(key);
        self.pr_reviews.drafts.remove(key);
        if self.pr_reviews.writing.as_ref().is_some_and(|(writing, _)| writing == key) {
            self.pr_reviews.writing = None;
        }
        if self.pr_reviews.dialog.as_ref().is_some_and(|d| d.key == key) {
            self.pr_reviews.dialog = None;
        }
        if let Some(entry) = self.pull_requests.iter_mut().find(|p| p.key() == key) {
            entry.viewer_review_requested = false;
        }
        self.place_pr_comments(key);
    }

    /// Takes the answer to a review of `key`, if one was on its way. Returns whether it was, and
    /// the error if nothing on screen says it.
    pub(super) fn pr_review_answered(
        &mut self,
        key: &str,
        error: Option<&str>,
    ) -> (bool, Option<String>) {
        if !self.pr_reviews.sending.remove(key) {
            return (false, error.map(str::to_owned));
        }
        let Some(error) = error else {
            self.finish_pr_review(key);
            return (true, None);
        };
        match self.pr_reviews.dialog.as_mut().filter(|d| d.key == key) {
            Some(dialog) => {
                dialog.error = Some(error.to_owned());
                (true, None)
            }
            None => (true, Some(error.to_owned())),
        }
    }

    /// Forgets the reviews written on a server that was left.
    pub(super) fn forget_pr_reviews(&mut self) {
        self.pr_reviews = PrReviews::default();
        self.pr_confirm_close = None;
    }

    /// Asks before closing the pull request in view without merging it.
    pub fn ask_close_pr(&mut self) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        if view.action_busy.is_some() || !PrGate::of(self, view).can_close {
            return;
        }
        let key = view.key.clone();
        self.clear_active_tooltip();
        self.close_pr_reply();
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.pr_confirm_close = Some(key);
    }

    pub fn cancel_close_pr(&mut self) {
        self.pr_confirm_close = None;
    }

    /// The pull request that the open question is about.
    pub fn closing_pr(&self) -> Option<&OpenPullRequestView> {
        self.pr_view(self.pr_confirm_close.as_deref()?)
    }

    pub fn confirm_close_pr(&mut self) {
        let Some(key) = self.pr_confirm_close.take() else {
            return;
        };
        if self.pr_gate(&key).is_some_and(|gate| gate.can_close) {
            self.set_pr_open(&key, false);
        }
    }

    pub fn reopen_active_pr(&mut self) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let key = view.key.clone();
        if PrGate::of(self, view).can_reopen {
            self.set_pr_open(&key, true);
        }
    }

    fn set_pr_open(&mut self, key: &str, open: bool) {
        let env_id = self.pr_view(key).and_then(|v| v.environment_id.clone());
        let live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.pr_view_mut(key).filter(|view| view.action_busy.is_none()) else {
            return;
        };
        // `reopen` is what reopening a review thread is called.
        let (busy, action) = if open { ("reopen-pr", "reopen") } else { ("close", "close") };
        if !live {
            let number = view.number;
            self.finish_pr_action(key, busy);
            let done = if open { "Reopened" } else { "Closed" };
            self.set_notice_banner(format!("{done} PR #{number} (Demo)"));
            return;
        }
        view.action_busy = Some(busy.to_owned());
        let command = ClientCommand::RunPullRequestAction {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
            action: action.to_owned(),
            merge_method: None,
            expected_head_sha: None,
            stack_number: None,
            expected_stack_heads: None,
        };
        self.send_to_pr_env(env_id.as_deref(), command);
    }
}
