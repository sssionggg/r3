#![forbid(unsafe_code)]

//! Asking the user whether a panel may do something, and the list of what they said. How a
//! question is worded is r3's: a panel only gets to say its name.

use rune::{El, ScrollSpec, Tx, col, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit};

use crate::app::{AppState, Ask, Asked, OpenPullRequestView, PrReady, Reply, Standing};
use crate::custom::net::{Request, Whereabouts};
use crate::custom::permission::{Action, PrAction, ThreadAction, can_be_kept, in_words, site_name};
use crate::protocol::{
    CheckOutcome, is_unsafe_display_char, sanitize_for_security_display, single_line_title,
};
use crate::ui::dialogs::settings::{settings_card, settings_row, settings_section};
use crate::ui::theme::{
    Button, ICON_EXTERNAL, loading_spinner, segmented, small_button, small_prose,
};

/// The panel's name, without anything in it that could pass for r3's own words.
pub fn name_of(s: &AppState, panel: &str) -> String {
    if panel == crate::app::SHORTCUT_ORIGIN {
        return "Keyboard shortcut".to_owned();
    }
    let title = s.custom.doc.spec.panels.get(panel).map_or(panel, |p| p.title(panel));
    let plain: String = title
        .chars()
        .filter(|&c| {
            !c.is_control() && !is_unsafe_display_char(c) && !matches!(c, '“' | '”' | '"' | '?')
        })
        .collect();
    let short: String = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match short.char_indices().nth(32) {
        Some((end, _)) => format!("{}…", short[..end].trim_end()),
        None => short,
    }
}

fn counted(count: usize, one: &str, many: &str) -> String {
    if count == 1 { one.to_owned() } else { format!("{count} {many}") }
}

/// What the question is about, as in "Let the panel … do this?"
fn deed(s: &AppState, ask: &Ask, count: usize) -> String {
    let threads = counted(count, "this thread", "threads");
    let (action, pr) = match &ask.what {
        Asked::Act { action, pr, .. } => (action, pr.as_deref()),
        Asked::Site { site, .. } => return format!("connect to {}", site_name(site)),
        Asked::Open { .. } => return "open this page in your browser".to_owned(),
    };
    match action {
        Action::Thread { what, .. } => match what {
            ThreadAction::Send(_) if count == 1 => "send this message".to_owned(),
            ThreadAction::Send(_) => format!("send this message to {count} threads"),
            ThreadAction::Stop => format!("stop {}", counted(count, "this agent", "agents")),
            ThreadAction::Settle(true) => format!("settle {threads}"),
            ThreadAction::Settle(false) => format!("move {threads} back to the inbox"),
            ThreadAction::Pin(true) => format!("pin {threads}"),
            ThreadAction::Pin(false) => format!("unpin {threads}"),
            ThreadAction::Snooze(until) => match until.as_deref() {
                Some("1h") => format!("snooze {threads} for an hour"),
                Some("3h") => format!("snooze {threads} for 3 hours"),
                Some("week") => format!("snooze {threads} for a week"),
                Some(_) => format!("snooze {threads} until tomorrow"),
                None => format!("wake {threads}"),
            },
            ThreadAction::Archive => format!("archive {threads}"),
            ThreadAction::Delete => format!("delete {threads} for good"),
        },
        Action::Start { .. } => "start a thread".to_owned(),
        Action::PullRequest { what: PrAction::Approve, .. } => "approve this pull request".to_owned(),
        Action::PullRequest { what: PrAction::Merge, .. } => {
            let layers = pr.and_then(|key| s.pr_view(key)).map_or(1, |view| stacked(view).len().max(1));
            format!("merge {}", counted(layers, "this pull request", "pull requests"))
        }
    }
}

/// The pull requests that merging `view` merges, when it is part of a stack: number and title.
fn stacked(view: &OpenPullRequestView) -> Vec<(u64, String)> {
    if !view.supports_stack_actions() {
        return Vec::new();
    }
    let layers = view.stack_merge_layers().unwrap_or_default();
    layers.into_iter().map(|l| (l.number, l.title.clone().unwrap_or_default())).collect()
}

fn small(words: impl Into<String>, k: &Kit) -> El {
    text(words.into()).font(small_prose(k)).color(k.c.text_muted).wrap()
}

/// A box for what comes from elsewhere, which scrolls when there is much of it.
fn framed(key: &str, inside: El, k: &Kit) -> El {
    let content = col()
        .w_full()
        .min_h(0.0)
        .shrink()
        .scroll(ScrollSpec::default())
        .child(inside.w_full().px(12.0).py(10.0));
    rune_kit::scroll_bar(k, &format!("confirm-panel-{key}-area"), &format!("confirm-panel-{key}"), content)
        .w_full()
        .max_h(220.0)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(k.c.bg_deep)
}

/// The words a panel sends, all of them: panels can't send hidden characters, and if one got here
/// anyway it would be written out.
fn message(words: &str, k: &Kit) -> El {
    let words = text(sanitize_for_security_display(words).0)
        .key("confirm-panel-message-text")
        .font(k.ty.ui)
        .color(k.c.text_base)
        .selectable(true)
        .wrap_anywhere();
    framed("message", col().child(words), k)
}

/// The threads it is about, by name.
fn threads(s: &AppState, question: &[&Ask], k: &Kit) -> El {
    let lines = question.iter().filter_map(|ask| match &ask.what {
        Asked::Act { action: Action::Thread { id, .. }, .. } => s.thread_by_id(id),
        _ => None,
    });
    let lines = lines.map(|thread| {
        let project = s
            .project_for(&thread.project_id)
            .map(|p| crate::protocol::sanitize_for_security_display(&single_line_title(&p.title)).0);
        let thread_title =
            crate::protocol::sanitize_for_security_display(&single_line_title(&thread.title)).0;
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(
                text(thread_title)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .children(project.map(|p| text(p).font(k.ty.small).color(k.c.text_faint).shrink_by(0.0)))
    });
    framed("threads", col().gap(6.0).children(lines), k)
}

fn checks_in_words(view: &OpenPullRequestView) -> Option<String> {
    let checks = &view.detail.as_ref()?.checks;
    let count = |is: fn(CheckOutcome) -> bool| checks.iter().filter(|c| is(c.outcome())).count();
    let (failed, running) =
        (count(CheckOutcome::needs_attention), count(|outcome| outcome == CheckOutcome::Pending));
    let all = checks.len();
    Some(match (all, failed, running) {
        (0, ..) => "No checks".to_owned(),
        (1, 0, 0) => "1 check done, not failed".to_owned(),
        (_, 0, 0) => format!("{all} checks done, none failed"),
        (_, 0, _) => format!("{running} of {all} checks still running"),
        _ => format!("{failed} of {all} checks failed"),
    })
}

/// The pull request as its host has it now, whatever the panel shows of it.
fn pull_request(s: &AppState, key: &str, what: PrAction, k: &Kit) -> El {
    let c = &k.c;
    let ready = s.pr_ready(key, what);
    let mut facts = col().gap(4.0);
    if let Some(view) = s.pr_view(key) {
        let title = view.detail.as_ref().map(|d| d.title.clone()).filter(|t| !t.is_empty());
        let title = title.or_else(|| view.fallback_title.clone()).unwrap_or_default();
        facts = facts
            .child(text(title).font(k.ty.ui_medium).color(c.text_base).wrap_anywhere())
            .child(small(key.to_owned(), k));
        if let Some(detail) = &view.detail {
            let mut lines = vec![format!("{} → {}", detail.head_branch, detail.base_branch)];
            lines.extend(checks_in_words(view));
            facts = facts.child(small(lines.join(" · "), k));
        }
        let layers = stacked(view);
        if what == PrAction::Merge && layers.len() > 1 {
            facts = facts.child(small("It is on top of others, which are merged with it:", k).mt(4.0));
            facts = facts.children(layers.iter().map(|(number, title)| {
                text(format!("#{number} {title}")).font(k.ty.ui).color(c.text_base).truncate()
            }));
        }
    }
    let state = match ready {
        PrReady::Yes => None,
        PrReady::Checking => {
            Some(waiting("confirm-panel-checking", "Checking how it stands…", k))
        }
        PrReady::No(why) => {
            let verb = if what == PrAction::Merge { "merged" } else { "approved" };
            let words = format!("It can’t be {verb} now: {why}.");
            Some(text(words).font(small_prose(k)).color(c.warning.fg).wrap())
        }
    };
    col().w_full().gap(8.0).child(framed("pr", facts, k)).children(state)
}

/// An address, all of it: what a panel tells a site can be anywhere in it.
fn address(words: String, k: &Kit) -> El {
    text(words).font(k.ty.small.mono()).color(k.c.text_base).selectable(true).wrap_anywhere()
}

fn website(site: &str, place: Whereabouts, what: Vec<String>, is_site: bool, k: &Kit) -> El {
    let more = what.len().saturating_sub(4);
    let list = col()
        .gap(4.0)
        .children(what.into_iter().take(4).map(|words| address(words, k)))
        .children((more > 0).then(|| small(format!("and {more} more"), k)));
    let host = site_name(site);
    let mut words = if is_site {
        format!(
            "Once allowed, this panel’s code can send any request to {host} — including r3 \
             metadata it can see, such as thread, project, and PR titles, workspace paths, usage \
             limits, and focused-server Hub events (known token formats are redacted on a \
             best-effort basis; saved credentials are never exposed)."
        )
    } else {
        format!(
            "Opening this link can pass {host} anything the panel’s code put in the URL — \
             including r3 metadata it can see, such as thread, project, and PR titles, workspace \
             paths, usage limits, and focused-server Hub events (known token formats are redacted \
             on a best-effort basis; saved credentials are never exposed)."
        )
    };
    match place {
        Whereabouts::Nearby => words.push_str(&format!(" {host} is on this computer or its network.")),
        Whereabouts::Unknown => words.push_str(&format!(" r3 couldn’t find out where {host} is.")),
        Whereabouts::OnTheWeb => {}
    }
    if place != Whereabouts::Nearby && site.starts_with("http://") {
        words.push_str(" The connection isn’t encrypted.");
    }
    let list = framed("requests", list, k);
    col().w_full().gap(8.0).child(list).child(small(words, k))
}

/// Says what r3 is still finding out.
fn waiting(key: &str, words: &str, k: &Kit) -> El {
    row()
        .key(key.to_owned())
        .gap(6.0)
        .center_y()
        .child(loading_spinner(12.0, k.c.text_muted))
        .child(small(words, k))
}

fn button(label: &str, variant: ButtonVariant, off: bool, reply: Reply, key: &str, k: &Kit) -> El {
    Button::new(label)
        .variant(variant)
        .disabled(off)
        .on_press(move |s: &mut AppState, tx: &mut Tx| s.answer_panel(reply, tx))
        .build(k)
        .press_on_return()
        .key(format!("confirm-panel-{key}"))
}

fn mount_full_access(k: &Kit, layer: &mut Vec<El>) {
    let body = col()
        .w_full()
        .gap(8.0)
        .child(
            text(
                "Panels are small programs that agents wrote. With full access they send messages, \
                 start and delete threads, merge and approve pull requests, and connect to any \
                 website or local server without asking you. So do the ones agents add later.",
            )
            .font(k.ty.ui)
            .color(k.c.text_base)
            .wrap(),
        )
        .child(small(
            "They still touch threads and pull requests only after you press something in them, \
             and can’t answer what agents ask you or see your secrets.",
            k,
        ));
    let no = button("Cancel", ButtonVariant::Neutral, false, Reply::No, "no", k).default_button();
    let yes = button("Give full access", ButtonVariant::Outline, false, Reply::Once, "yes", k);
    Dialog::new("confirm-panel", "Give panels full access?")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(row().gap(8.0).child(no).child(yes))
        .on_close(AppState::refuse_panel)
        .build(k, layer);
}

/// Asks whether a panel may do what it wants to. Return says no, as in every question about
/// something that can't be taken back.
pub fn mount(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.panel_access.confirms_full_access {
        return mount_full_access(k, layer);
    }
    let question = s.panel_access.question();
    let Some(ask) = question.first() else { return };
    let kind = ask.permission();
    let kind = kind.as_ref();
    let mut notes = Vec::new();
    let place = s.place_asked_about(ask).unwrap_or(Whereabouts::OnTheWeb);
    let mut ready = true;
    let body = match &ask.what {
        Asked::Site { site, waiting } => {
            let line = |request: &Request| format!("{} {}", request.method, request.url);
            website(site, place, waiting.iter().map(|(request, _)| line(request)).collect(), true, k)
        }
        Asked::Open { site, url } => website(site, place, vec![url.clone()], false, k),
        Asked::Act { action, pr, .. } => match action {
            Action::Thread { what, .. } => {
                let mut body = col().w_full().gap(8.0);
                if let ThreadAction::Send(words) = what {
                    body = body.child(message(words, k)).child(small("To", k));
                }
                if *what == ThreadAction::Delete {
                    notes.push(s.what_deleting_takes(question.iter().filter_map(|ask| match &ask.what {
                        Asked::Act { action: Action::Thread { id, .. }, .. } => Some(id.as_str()),
                        _ => None,
                    })));
                }
                body.child(threads(s, &question, k))
            }
            Action::Start { project, text } => {
                let project = s.panel_thread_project(project.as_deref());
                let place = format!("In {}, with your settings for new threads.", project.unwrap_or("a project"));
                col().w_full().gap(8.0).child(message(text, k)).child(small(place, k))
            }
            Action::PullRequest { what, .. } => {
                let key = pr.as_deref().unwrap_or_default();
                ready = s.pr_ready(key, *what) == PrReady::Yes;
                pull_request(s, key, *what, k)
            }
        },
    };
    let is_site = matches!(ask.what, Asked::Site { .. });
    if can_be_kept(kind) {
        let now = if is_site { "“Allow for now” lasts until r3 quits. " } else { "" };
        notes.push(format!(
            "{now}“Always allow” lets this panel {} without asking, until its code changes. You \
             can take that back in Settings › Customize.",
            in_words(kind)
        ));
    }
    if !is_site && s.panel_access.more() > 0 {
        notes.push("“Don’t allow” also declines this panel’s other pending actions. Website permissions are separate.".to_owned());
    } else if is_site && s.panel_access.more() > 0 {
        notes.push("This choice applies only to this site. Other requests are pending.".to_owned());
    }
    let mut footer = row().gap(8.0).child(
        button("Don’t allow", ButtonVariant::Neutral, false, Reply::No, "no", k).default_button(),
    );
    if can_be_kept(kind) {
        let once = if is_site { "Allow for now" } else { "Allow once" };
        footer = footer
            .child(button("Always allow", ButtonVariant::Outline, !ready, Reply::Always, "always", k))
            .child(button(once, ButtonVariant::Outline, !ready, Reply::Once, "once", k));
    } else {
        footer = footer.child(
            Button::new("Delete")
                .destructive()
                .on_press(|s: &mut AppState, tx: &mut Tx| s.answer_panel(Reply::Once, tx))
                .build(k)
                .press_on_return()
                .key("confirm-panel-once"),
        );
    }
    let title = format!("Let the panel “{}” {}?", name_of(s, &ask.panel), deed(s, ask, question.len()));
    Dialog::new("confirm-panel", title)
        .open(true)
        .width(500.0)
        .fit()
        .body_padded(true)
        .child(col().w_full().gap(12.0).child(body).children(notes.into_iter().map(|n| small(n, k))))
        .footer(footer)
        .on_close(AppState::refuse_panel)
        .build(k, layer);
}

/// A small sign on a panel that waits to be let through to a site, which opens the question.
pub fn allow_mark(id: &str, site: &str, k: &Kit) -> El {
    let c = &k.c;
    let site = site_name(site);
    let panel = id.to_owned();
    super::panels::status_pill(
        format!("custom-allow/{id}"),
        &ICON_EXTERNAL,
        format!("Allow {site}?"),
        c.bg_accent,
        c.text_base,
        k,
    )
    .label(format!("{id} wants to connect to {site}"))
    .help("This panel wants to connect to a website. Press to decide.")
    .on_press(move |s: &mut AppState| s.open_panel_question(&panel))
}

/// Settings › Customize: whether panels ask, and the answers that spare the user a question.
pub fn settings(s: &AppState, k: &Kit) -> El {
    let full = s.persisted.panel_permissions.full_access;
    let mut rows = vec![settings_row(
        "What panels may do",
        if full {
            "Panels act on threads and pull requests and connect to websites without asking."
        } else {
            "r3 asks before a panel acts on threads or pull requests, or connects to a website. \
             When a panel’s code changes, it asks again."
        },
        segmented(
            "custom-access",
            &[
                ("custom-access-ask", "Ask first", false),
                ("custom-access-full", "Full access", true),
            ],
            full,
            |s: &mut AppState, on, _: &mut Tx| s.choose_panel_full_access(on),
            k,
        ),
        k,
    )];
    // With full access, nothing below would make a difference.
    let answers = if full { Vec::new() } else { s.standing_answers() };
    for (panel, what, standing) in answers {
        let words = in_words(what);
        let about = match standing {
            Standing::Always => format!("May {words} without asking"),
            Standing::UntilQuit => format!("May {words} until r3 quits"),
            Standing::Refused => format!("May not {words}"),
        };
        let (id, kind) = (panel.to_owned(), what.to_owned());
        let again =
            small_button(format!("custom-ask-again/{panel}/{what}"), "Ask again", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState| s.ask_again(&id, &kind))
                .build(k);
        rows.push(settings_row(&name_of(s, panel), &about, again, k));
    }
    settings_section("Permissions", None, None, settings_card(rows, k), k)
}
