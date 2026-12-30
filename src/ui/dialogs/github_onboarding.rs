#![forbid(unsafe_code)]

//! Setting up GitHub → Hub: what to push and how on the left, and what Hub would show with that
//! on the right.

use rune::{Color, Cursor, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit};

use crate::app::github_onboarding::{GithubDelivery, GithubReplay, GithubTrigger, ReplayRow};
use crate::app::{ActiveModal, AppState};
use crate::hub_events::{CustomEventInput, HubRoute, cli_command};
use crate::ui::master_home::chip_pill;
use crate::ui::theme::{
    Button, ICON_CHECK, ICON_PR, TabStop as _, h_rule, loading_spinner, small_button,
};

/// Narrower than this the preview goes, as the choices need the room.
const PREVIEW_FROM_W: f32 = 800.0;
const PREVIEW_W: f32 = 330.0;
/// The columns of the levels.
const ROUTE_W: f32 = 62.0;
/// The rows of each group that the preview shows before it only counts.
const PREVIEW_ROWS: usize = 3;

pub(super) fn mount_github_onboarding(
    s: &AppState,
    k: &Kit,
    window: (f32, f32),
    layer: &mut Vec<El>,
) {
    if s.active_modal != ActiveModal::GitHubOnboarding {
        return;
    }
    let (win_w, win_h) = window;
    let has_preview = win_w >= PREVIEW_FROM_W;
    let width = if has_preview { 900.0 } else { 560.0_f32 }.min(win_w - 40.0);
    // One height for both steps, so that the buttons stay where they are.
    let height = (win_h - 190.0).clamp(260.0, 470.0);
    let ob = &s.github_onboarding;
    let pane = if ob.step == 0 { what_to_push(s, k) } else { how_to_push(s, k) };
    let body = row()
        .key("github-onboarding-body")
        .w_full()
        .h(height)
        .items_start()
        .child(
            col()
                .key(if ob.step == 0 { "github-step/what" } else { "github-step/how" })
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .pr(if has_preview { 20.0 } else { 0.0 })
                .scroll(ScrollSpec { stick_bottom: false })
                .child(pane),
        )
        .children(has_preview.then(|| preview(&s.github_replay(), k).h_full()));

    let error = ob.error.clone().map(|error| {
        text(error)
            .key("github-error")
            .role("alert")
            .w_full()
            .font(k.ty.small)
            .color(k.c.danger.fg)
            .wrap()
    });
    Dialog::new(
        "github-onboarding",
        if ob.step == 0 {
            "What should GitHub push to Hub?"
        } else {
            "Push GitHub events with r3 hub"
        },
    )
    .open(true)
    .width(width)
    .fit()
    .body_padded(true)
    .child(col().w_full().gap(10.0).child(body).children(error))
    .footer(footer(s, k))
    .on_close(AppState::close_modals)
    .build(k, layer);
}

fn footer(s: &AppState, k: &Kit) -> El {
    let ob = &s.github_onboarding;
    let step = text(format!("Step {} of 2", ob.step + 1))
        .key("github-step-count")
        .font(k.ty.small)
        .color(k.c.text_faint)
        .nowrap();
    let bar = row().w_full().gap(8.0).center_y().child(step).child(el().grow(1.0));
    if ob.step == 0 {
        return bar
            .child(
                Button::new("Not now")
                    .variant(ButtonVariant::Ghost)
                    .on_press(AppState::skip_github_onboarding)
                    .build(k)
                    .key("github-not-now"),
            )
            .child(
                Button::new("Continue →")
                    .variant(ButtonVariant::Contrast)
                    .on_press(|s: &mut AppState| s.github_onboarding.step = 1)
                    .build(k)
                    .key("github-continue"),
            );
    }
    let can_install = s.can("orchestration:operate") && !ob.installing;
    bar.children(ob.installing.then(|| loading_spinner(13.0, k.c.text_muted)))
        .child(
            Button::new("Back")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| {
                    s.github_onboarding.step = 0;
                    s.github_onboarding.error = None;
                })
                .build(k)
                .key("github-back"),
        )
        .child(
            Button::new(if ob.installing { "Setting up…" } else { "Set up" })
                .variant(ButtonVariant::Contrast)
                .disabled(!can_install)
                .on_press(AppState::install_github_onboarding)
                .build(k)
                .key("github-install"),
        )
}

fn heading(words: &str, k: &Kit) -> El {
    text(words.to_owned()).font(k.ty.small_medium).color(k.c.text_muted).nowrap()
}

fn note(words: impl Into<String>, k: &Kit) -> El {
    text(words.into()).w_full().font(k.ty.small).color(k.c.text_faint).wrap()
}

/// A box that is ticked or not, then what it is for.
fn check_row(key: &str, is_on: bool, label: &str, detail: &str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key(key.to_owned())
        .role("checkbox")
        .checked(is_on)
        .label(label.to_owned())
        .tab_stop(k)
        .w_full()
        .gap(9.0)
        .py(4.0)
        .items_start()
        .cursor(Cursor::Pointer)
        .child(
            row()
                .size(15.0, 15.0)
                .mt(2.0)
                .radius(4.0)
                .center()
                .shrink_by(0.0)
                .fill(if is_on { c.bg_accent } else { Color::TRANSPARENT })
                .border(1.0, if is_on { c.bg_accent } else { c.border_base })
                .children(is_on.then(|| icon(&ICON_CHECK, 10.0).color(Color::WHITE))),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(text(label.to_owned()).font(k.ty.ui).color(c.text_base).wrap())
                .child(note(detail, k)),
        )
}

/// Step 1: the repositories, and where each thing that happens in them lands.
fn what_to_push(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let ob = &s.github_onboarding;
    let choices = s.github_repo_choices();
    let (on_github, elsewhere): (Vec<_>, Vec<_>) =
        choices.into_iter().partition(|choice| choice.repo.is_some());
    let mut repos = row().key("github-repos").w_full().gap(6.0).flex_wrap();
    for repo in on_github.iter().filter_map(|choice| choice.repo.clone()) {
        let is_on = !ob.left_out.contains(&repo);
        let name = repo.clone();
        repos = repos.child(
            row()
                .key(format!("github-repo/{repo}"))
                .role("checkbox")
                .checked(is_on)
                .label(repo.clone())
                .tab_stop(k)
                .h(24.0)
                .px(9.0)
                .gap(5.0)
                .radius(12.0)
                .center_y()
                .max_w(260.0)
                .cursor(Cursor::Pointer)
                .fill(if is_on { c.layer_03 } else { Color::TRANSPARENT })
                .border(1.0, if is_on { c.border_base } else { c.border_weak })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| s.toggle_github_repo(&name))
                .children(is_on.then(|| icon(&ICON_CHECK, 10.0).color(c.text_accent)))
                .child(
                    text(repo)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(if is_on { c.text_strong } else { c.text_faint })
                        .truncate(),
                ),
        );
    }
    let missing = match (on_github.is_empty(), elsewhere.len()) {
        (true, _) => Some(
            "None of this server’s projects has a remote on GitHub that r3 can see.".to_owned(),
        ),
        (false, 0) => None,
        (false, 1) => Some(format!("{} has no remote on GitHub.", elsewhere[0].title)),
        (false, n) => Some(format!("{n} more projects have no remote on GitHub.")),
    };

    let columns = row()
        .w_full()
        .h(20.0)
        .center_y()
        .child(el().grow(1.0))
        .children(HubRoute::ALL.map(|route| {
            row().w(ROUTE_W).center().shrink_by(0.0).child(
                text(route.label())
                    .font(k.ty.small)
                    .color(if route == HubRoute::Decide { c.warning.fg } else { c.text_faint })
                    .nowrap(),
            )
        }));
    let mut matrix = col().key("github-routes").w_full().child(columns);
    for trigger in GithubTrigger::ALL {
        let picked = ob.route(trigger);
        let cells = HubRoute::ALL.map(|route| {
            let is_on = picked == route;
            let ink = match route {
                HubRoute::Decide => c.warning.fg,
                HubRoute::Unread => c.text_accent,
                HubRoute::Receipt | HubRoute::Off => c.text_muted,
            };
            row()
                .key(format!("github-route/{}/{}", trigger.name(), route.name()))
                .role("radio")
                .checked(is_on)
                .label(format!("{}: {}", trigger.label(), route.label()))
                .tab_stop(k)
                .w(ROUTE_W)
                .h(28.0)
                .radius(k.radius.sm)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| s.set_github_route(trigger, route))
                .child(
                    row()
                        .size(14.0, 14.0)
                        .radius(7.0)
                        .center()
                        .border(1.0, if is_on { ink } else { c.border_base })
                        .children(is_on.then(|| el().size(8.0, 8.0).radius(4.0).fill(ink))),
                )
        });
        matrix = matrix.child(h_rule(k).key(format!("github-route-div/{}", trigger.name()))).child(
            row()
                .w_full()
                .min_h(32.0)
                .center_y()
                .child(
                    text(trigger.label())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.ui)
                        .color(if picked == HubRoute::Off { c.text_faint } else { c.text_base })
                        .truncate(),
                )
                .children(cells),
        );
    }

    col()
        .w_full()
        .gap(16.0)
        .child(
            col()
                .w_full()
                .gap(7.0)
                .child(heading("Repositories", k))
                .children((!on_github.is_empty()).then_some(repos))
                .children(missing.map(|words| note(words, k).key("github-repos-missing"))),
        )
        .child(col().w_full().gap(4.0).child(heading("Where it lands", k)).child(matrix))
        .child(
            check_row(
                "github-wake",
                ob.wake,
                "Also wake the PR’s thread when a check fails (uses tokens)",
                "An agent run finds the thread and tells it to look. Everything else stays without one.",
                k,
            )
            .on_press(|s: &mut AppState| s.github_onboarding.wake ^= true),
        )
}

/// An event like the ones that will be pushed, made from what the preview shows.
fn sample_event(replay: &GithubReplay) -> CustomEventInput {
    let row = replay.rows.first();
    let subject = row.map_or("acme/app#412", |row| row.subject.as_str());
    let (repo, number) = subject.split_once('#').unwrap_or((subject, "1"));
    let trigger = row.map_or(GithubTrigger::ReviewRequested, |row| row.trigger);
    let title = row.map_or("Review requested", |row| row.title.as_str());
    CustomEventInput {
        key: Some(format!("gh:{subject}:{}", trigger.name())),
        level: row.and_then(|row| row.route.level()).unwrap_or_default(),
        source: Some("github".to_owned()),
        title: Some(title.to_owned()),
        repo: Some(repo.to_owned()),
        pr: number.parse().ok(),
        ..CustomEventInput::default()
    }
}

fn code(key: &str, words: String, max_h: Option<f32>, k: &Kit) -> El {
    let c = &k.c;
    let body = text(words)
        .w_full()
        .font(k.ty.small.mono())
        .color(c.text_base)
        .selectable(true)
        .wrap_anywhere();
    let frame = col()
        .key(key.to_owned())
        .w_full()
        .px(10.0)
        .py(8.0)
        .radius(k.radius.sm)
        .fill(c.layer_01)
        .border(1.0, c.border_weak);
    match max_h {
        Some(h) => frame.max_h(h).scroll(ScrollSpec { stick_bottom: false }).child(body),
        None => frame.child(body),
    }
}

/// Step 2: how the events get here, and exactly what will run.
fn how_to_push(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let ob = &s.github_onboarding;
    let picked = s.github_delivery();
    // The one that works with this server without anything to set up by hand.
    let fits = {
        let is_far = s.connection.is_live() && !s.is_local_unproxied_server();
        if is_far { GithubDelivery::Remote } else { GithubDelivery::Scheduled }
    };
    let mut ways = col().key("github-deliveries").role("radiogroup").w_full().gap(6.0);
    for way in GithubDelivery::ALL {
        let is_on = way == picked;
        ways = ways.child(
            row()
                .key(format!("github-delivery/{}", way.name()))
                .role("radio")
                .checked(is_on)
                .label(format!("{}. {}", way.label(), way.cost()))
                .tab_stop(k)
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(10.0)
                .items_start()
                .radius(k.radius.md)
                .cursor(Cursor::Pointer)
                .fill(if is_on { c.layer_02 } else { Color::TRANSPARENT })
                .border(1.0, if is_on { c.border_base } else { c.border_weak })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState| {
                    s.github_onboarding.delivery = Some(way);
                    s.github_onboarding.error = None;
                })
                .child(
                    row()
                        .size(14.0, 14.0)
                        .mt(3.0)
                        .radius(7.0)
                        .center()
                        .shrink_by(0.0)
                        .border(1.0, if is_on { c.text_accent } else { c.border_base })
                        .children(
                            is_on.then(|| el().size(8.0, 8.0).radius(4.0).fill(c.text_accent)),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .flex_wrap()
                                .child(
                                    text(way.label())
                                        .font(k.ty.ui_medium)
                                        .color(c.text_strong)
                                        .nowrap(),
                                )
                                .children((way == fits).then(|| {
                                    chip_pill("Recommended", c.text_accent, c.bg_accent.alpha(0.14), k)
                                }))
                                .child(
                                    text(way.cost())
                                        .font(k.ty.small)
                                        .color(c.text_muted)
                                        .nowrap(),
                                ),
                        )
                        .child(note(way.detail(), k)),
                ),
        );
    }

    let sample = sample_event(&s.github_replay());
    let (caption, example) = if picked == GithubDelivery::Scheduled {
        ("Each event is pushed like this", cli_command(&sample))
    } else {
        let json = serde_json::to_string_pretty(&sample).unwrap_or_default();
        ("The agent’s whole reply", format!("```r3-hub\n{json}\n```"))
    };
    let mut exact = col()
        .w_full()
        .gap(6.0)
        .child(heading(caption, k))
        .child(code("github-example", example, None, k));
    if let Some(script) = s.github_check_script() {
        let is_open = ob.shows_script;
        exact = exact.child(
            row().w_full().child(
                small_button(
                    "github-show-script",
                    if is_open { "Hide the check" } else { "Show the whole check" },
                    ButtonVariant::Ghost,
                )
                .on_press(|s: &mut AppState| s.github_onboarding.shows_script ^= true)
                .build(k)
                .expanded(is_open),
            ),
        );
        if is_open {
            exact = exact.child(code("github-script", script, Some(200.0), k));
        }
    }
    let after = match picked {
        GithubDelivery::Scheduled => {
            "This adds an automation that you can change or turn off under Automations. The computer it runs on needs gh, signed in."
        }
        GithubDelivery::Webhook => {
            "This adds an automation with an address of its own. Copy it from Automations into Settings › Webhooks of each repository, with JSON as the content type."
        }
        GithubDelivery::Remote => {
            "This adds an automation on the server you are connected to. That computer needs gh, signed in."
        }
    };
    col()
        .w_full()
        .gap(16.0)
        .child(ways)
        .child(exact)
        .child(note(after, k).key("github-after"))
        .children((!s.can("orchestration:operate")).then(|| {
            note("This session is read-only, so it can’t add an automation.", k)
                .key("github-read-only")
        }))
}

/// What lands where with these choices.
fn preview(replay: &GithubReplay, k: &Kit) -> El {
    let c = &k.c;
    let (title, about) = if replay.is_sample {
        ("Sample day", "No pull requests are loaded yet, so this is made up.")
    } else {
        ("With your pull requests", "The ones r3 has loaded, as they are now.")
    };
    let mut pane = col()
        .key("github-preview")
        .role("region")
        .label("Preview")
        .w(PREVIEW_W)
        .shrink_by(0.0)
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .radius(k.radius.md)
        .fill(c.bg_base)
        .border(1.0, c.border_weak)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            col()
                .w_full()
                .gap(1.0)
                .child(
                    text(title)
                        .key("github-preview-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .nowrap(),
                )
                .child(note(about, k)),
        );
    for route in [HubRoute::Decide, HubRoute::Unread, HubRoute::Receipt] {
        let rows: Vec<&ReplayRow> = replay.landing_in(route).collect();
        let is_urgent = route == HubRoute::Decide && !rows.is_empty();
        let ink = if is_urgent { c.warning.fg } else { c.text_muted };
        let mut group = col()
            .key(format!("github-preview-group/{}", route.name()))
            .w_full()
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(text(route.label()).font(k.ty.small_medium).color(ink).nowrap())
                    .child(
                        text(rows.len().to_string())
                            .key(format!("github-preview-count/{}", route.name()))
                            .font(k.ty.small.mono())
                            .color(ink)
                            .nowrap(),
                    ),
            );
        if rows.is_empty() {
            group = group.child(note("Nothing", k));
        }
        for line in rows.iter().take(PREVIEW_ROWS) {
            group = group.child(preview_row(line, is_urgent, k));
        }
        if rows.len() > PREVIEW_ROWS {
            group = group.child(note(format!("and {} more", rows.len() - PREVIEW_ROWS), k));
        }
        pane = pane.child(group);
    }
    pane
}

fn preview_row(line: &ReplayRow, is_urgent: bool, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key(format!("github-preview-row/{}/{}", line.trigger.name(), line.subject))
        .w_full()
        .gap(8.0)
        .py(2.0)
        .items_start()
        .child(
            row()
                .size(18.0, 18.0)
                .mt(1.0)
                .radius(4.0)
                .center()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .child(icon(&ICON_PR, 11.0).color(if is_urgent { c.warning.fg } else { c.icon_muted })),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(line.title.clone())
                        .w_full()
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    text(format!("{} · {}", line.subject, line.trigger.label()))
                        .w_full()
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                ),
        )
}
