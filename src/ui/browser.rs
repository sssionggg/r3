#![forbid(unsafe_code)]

//! The Browser tab of the right panel. See `app::browser`.

use rune::{
    Color, Cursor, El, FileDialogOptions, Key, PointerButton, PointerEvent, ScrollSpec, SurfaceFit,
    TextEdit, Tx, col, el, icon, row, text,
};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, TextInput,
};

use crate::app::{
    AppState, BROWSER_ADDRESS, BROWSER_PAGE, OpenPage, PageStage, open_external_url, page_fit,
};
use crate::protocol::{
    BrowserTab, FileRequest, LocalSite, PageDialog, PageFile, PageHolder, PageLoad, PageMenu,
    load_failure, short_address, site_of,
};
use crate::ui::theme::{
    Button, CONTROL_H_SM, CONTROL_H_TOOLBAR, ICON_ARROW_LEFT, ICON_ARROW_RIGHT, ICON_CLOSE,
    ICON_EXTERNAL, ICON_GLOBE, ICON_PLUS, ICON_POINTER, ICON_REFRESH, SCROLL_FADE, TabStop as _,
    centered_status, close_icon_btn, elevate_floating, elevate_overlay, group_label, h_hairline,
    icon_tooltip, is_dark, loading_spinner, meta_font, meta_medium_font, scroll_pane,
    small_button,
};

const TABS_H: f32 = 32.0;
const BAR_H: f32 = 38.0;
/// How far below the panel's own bar the page begins.
pub(crate) const ABOVE_PAGE: f32 = TABS_H + BAR_H;
/// How tall the list of a page's select field gets.
const MENU_H: f32 = 260.0;
const MENU_ROW_H: f32 = 26.0;

pub fn browser_surface(s: &AppState, k: &Kit) -> El {
    let whole = col().key("browser").w_full().h_full().min_h(0.0);
    if !s.can_browse() {
        let why = if s.connection.is_live() {
            "This server has no browser, or this sign-in may not use it."
        } else {
            "The browser runs on the server. It is back once you are connected."
        };
        return whole.child(
            centered_status(None, "No browser here", Some(why), None, k).key("browser-missing"),
        );
    }
    let shown = s.shown_browser_tab();
    let tabs = s.browser_tabs();
    // Collapse the inner tab strip when only a single tab is active (or none are open)
    // so the page gains ~34px of vertical viewport; keep it when >1 tab or while picking a new tab.
    let show_tabs = tabs.len() > 1 || (tabs.len() == 1 && shown.is_none());
    let mut whole = whole;
    if show_tabs {
        whole = whole.child(tab_strip(&tabs, shown, k)).child(h_hairline(k));
    }
    whole
        .child(chrome(s, shown, !show_tabs, k))
        .child(h_hairline(k))
        .child(match shown {
            Some(tab) => stage(s, tab, k),
            None => new_tab(s, k),
        })
}

fn new_tab_button(enabled: bool, k: &Kit) -> El {
    icon_tooltip(
        IconButton::new(&ICON_PLUS)
            .label("New tab")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(!enabled)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.new_browser_tab();
                s.apply_pending_layout_effects(tx);
            })
            .build(k),
        "browser-new",
        "New tab",
        Some("⌘T"),
        Placement::Bottom,
    )
}

fn tab_strip(tabs: &[&BrowserTab], shown: Option<&BrowserTab>, k: &Kit) -> El {
    let c = &k.c;
    let mut strip = row()
        .key("browser-tabs")
        .role("tablist")
        .w_full()
        .h(TABS_H)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .shrink_by(0.0)
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(SCROLL_FADE)
        .scroll_margin(SCROLL_FADE);
    for tab in tabs {
        let on_screen = shown.is_some_and(|shown| shown.tab_id == tab.tab_id);
        let (id, id_close) = (tab.tab_id.clone(), tab.tab_id.clone());
        let label = tab.label();
        let mark = if tab.load == PageLoad::Loading {
            loading_spinner(12.0, c.text_muted)
        } else {
            icon(&ICON_GLOBE, 12.0).color(if on_screen { c.icon_base } else { c.icon_muted })
        };
        let underline = on_screen.then(|| {
            el().pin(Some(6.0), None, Some(6.0), Some(0.0))
                .h(2.0)
                .radius(1.0)
                .fill(c.border_strong)
        });
        strip = strip.child(
            row()
                .key(format!("browser-tab/{}", tab.tab_id))
                .role("tab")
                .label(label.clone())
                .a11y_selected(on_screen)
                .tab_stop(k)
                .h(TABS_H)
                .pl(8.0)
                .pr(3.0)
                .gap(6.0)
                .center_y()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(Color::TRANSPARENT)
                .hover_fill(c.hover)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.show_browser_tab(&id);
                    s.apply_pending_layout_effects(tx);
                })
                .child(mark)
                .child(
                    text(label.clone())
                        .max_w(150.0)
                        .font(if on_screen { meta_medium_font(k) } else { meta_font(k) })
                        .color(if on_screen { c.text_strong } else { c.text_muted })
                        .truncate(),
                )
                .child(icon_tooltip(
                    close_icon_btn(20.0, format!("Close {label}"), k)
                        .hover_fill(c.layer_03)
                        .opacity(if on_screen { 0.85 } else { 0.55 })
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.close_browser_tab(&id_close);
                            s.apply_pending_layout_effects(tx);
                        }),
                    format!("browser-tab-close/{}", tab.tab_id),
                    "Close",
                    on_screen.then_some("⌘W"),
                    Placement::Bottom,
                ))
                .children(underline),
        );
    }
    strip.child(new_tab_button(shown.is_some(), k))
}

/// Back, forward, reload, and where the page is.
fn chrome(s: &AppState, shown: Option<&BrowserTab>, show_new_tab: bool, k: &Kit) -> El {
    let page = s.browser.page();
    let is_yours = page.is_some_and(OpenPage::is_yours);
    let is_loading = shown.is_some_and(|tab| tab.load == PageLoad::Loading);
    let control = |glyph, key: &'static str, label: &'static str, shortcut, enabled: bool| {
        let button = IconButton::new(glyph)
            .label(label)
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .disabled(!enabled)
            .on_press(move |s: &mut AppState, tx: &mut Tx| match key {
                "browser-back" => s.page_back(),
                "browser-forward" => s.page_forward(),
                "browser-stop" => s.stop_page(),
                _ => s.reload_page(tx.mods().shift),
            })
            .build(k);
        icon_tooltip(button, key, label, shortcut, Placement::Bottom)
    };
    let reload = if is_loading && is_yours {
        control(&ICON_CLOSE, "browser-stop", "Stop", None, true)
    } else {
        control(&ICON_REFRESH, "browser-reload", "Reload", Some("⌘R"), is_yours)
    };
    let outside = s.outside_address().map(str::to_owned).map(|url| {
        icon_tooltip(
            IconButton::new(&ICON_EXTERNAL)
                .label("Open in your own browser")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |_: &mut AppState| open_external_url(&url))
                .build(k),
            "browser-outside",
            "Open in your own browser",
            None,
            Placement::Bottom,
        )
    });
    let release = is_yours.then(|| {
        let c = &k.c;
        let dark = is_dark(k);
        let wide = s.browser.room().map_or_else(|| s.right_panel_w.get(), |r| r[0]) >= 460.0;
        let label = if wide { "Release control" } else { "Release" };
        let pill = row()
            .role("button")
            .label("Release control")
            .tab_stop(k)
            .h(CONTROL_H_SM)
            .px(9.0)
            .gap(6.0)
            .center_y()
            .shrink_by(0.0)
            .radius(k.radius.sm)
            .fill(c.bg_accent.alpha(if dark { 0.16 } else { 0.10 }))
            .hover_fill(c.bg_accent.alpha(if dark { 0.24 } else { 0.16 }))
            .press_fill(c.bg_accent.alpha(if dark { 0.30 } else { 0.22 }))
            .border(1.0, c.bg_accent.alpha(if dark { 0.42 } else { 0.34 }))
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut AppState| s.release_page())
            .child(el().size(6.0, 6.0).radius(3.0).fill(c.bg_accent).shrink_by(0.0))
            .child(
                text(label)
                    .font(meta_medium_font(k))
                    .color(c.text_accent)
                    .shrink_by(0.0),
            );
        icon_tooltip(
            pill,
            "browser-control-release",
            "Let an agent use this page",
            None,
            Placement::Bottom,
        )
    });
    let single_tab_close = (show_new_tab).then_some(shown).flatten().map(|tab| {
        let id_close = tab.tab_id.clone();
        let label = tab.label();
        icon_tooltip(
            IconButton::new(&ICON_CLOSE)
                .label(format!("Close {label}"))
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.close_browser_tab(&id_close);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k),
            format!("browser-tab-close/{}", tab.tab_id),
            "Close tab",
            Some("⌘W"),
            Placement::Bottom,
        )
    });
    row()
        .key("browser-chrome")
        .w_full()
        .h(BAR_H)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .shrink_by(0.0)
        .children(shown.map(|tab| {
            row()
                .gap(1.0)
                .shrink_by(0.0)
                .child(control(
                    &ICON_ARROW_LEFT,
                    "browser-back",
                    "Back",
                    Some("⌘["),
                    is_yours && tab.can_go_back,
                ))
                .child(control(
                    &ICON_ARROW_RIGHT,
                    "browser-forward",
                    "Forward",
                    Some("⌘]"),
                    is_yours && tab.can_go_forward,
                ))
                .child(reload)
        }))
        .child(address(s, shown, k))
        .children(outside)
        .children(show_new_tab.then(|| new_tab_button(shown.is_some(), k)))
        .children(single_tab_close)
        .children(release)
}

fn address(s: &AppState, shown: Option<&BrowserTab>, k: &Kit) -> El {
    let field = &s.browser.address;
    // While nobody types in it, only the part that says where the page is.
    let short = shown.filter(|_| !field.focused).map(|tab| TextEdit::new(short_address(&tab.url)));
    let addr_k = crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_BROWSER_ADDR, |k| {
        let mut addr_k = k.clone();
        let dark = is_dark(k);
        addr_k.c.bg_base = k.c.layer_02.alpha(if dark { 0.65 } else { 0.70 });
        addr_k.c.border_base = k.c.border_weak;
        addr_k
    });
    let input = TextInput::new(short.as_ref().unwrap_or(field))
        .label("Address")
        .width(None)
        .height(CONTROL_H_TOOLBAR)
        .placeholder("Search or enter an address")
        .select_all_on_focus(true)
        .disabled(!s.can_go_elsewhere())
        .on_edit(|s: &mut AppState| &mut s.browser.address)
        .on_focus_change(|s: &mut AppState, focused, _| s.browser_address_focused(focused))
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            s.submit_browser_address();
            s.apply_pending_layout_effects(tx);
        })
        .on_key_preview(|s: &mut AppState, ev, tx| {
            let handled = if ev.key == Key::Escape {
                s.leave_browser_address();
                true
            } else {
                s.browser_shortcut(ev)
            };
            if handled {
                s.apply_pending_layout_effects(tx);
            }
            handled
        })
        .build(&addr_k)
        .key(BROWSER_ADDRESS)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    if field.focused { input } else { input.border(1.0, k.c.border_weak) }
}

fn problem(s: &AppState, k: &Kit) -> Option<El> {
    let why = s.browser.problem()?;
    Some(
        text(why.to_owned())
            .key("browser-problem")
            .role("alert")
            .w_full()
            .px(12.0)
            .py(8.0)
            .font(k.ty.small)
            .color(k.c.danger.fg)
            .wrap(),
    )
}

/// What there is to open while no tab is shown: the sites that run on the server's machine.
fn new_tab(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    if s.is_opening_page() {
        let spinner = loading_spinner(14.0, c.text_muted);
        return centered_status(Some(spinner), "Opening the page…", None, None, k)
            .key("browser-opening");
    }
    let sites = match s.browser.sites() {
        None => row()
            .key("browser-sites-looking")
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .child(loading_spinner(12.0, c.text_muted))
            .child(text("Looking for local sites…").font(k.ty.small).color(c.text_muted)),
        Some([]) => text("Nothing runs there now. Start a dev server, and it comes up here.")
            .key("browser-sites-none")
            .w_full()
            .px(12.0)
            .py(6.0)
            .font(k.ty.small)
            .color(c.text_muted)
            .wrap(),
        Some(sites) => col()
            .key("browser-sites")
            .role("list")
            .w_full()
            .px(4.0)
            .gap(1.0)
            .children(sites.iter().map(|site| local_site(s, site, k))),
    };
    let label = if s.environment.label.trim().is_empty() {
        "Sites on the server".to_owned()
    } else {
        format!("Sites on {}", s.environment.label.trim())
    };
    scroll_pane(
        "browser-new-tab",
        "browser-new-tab-scroll",
        col()
            .scroll(ScrollSpec::default())
            .py(10.0)
            .px(8.0)
            .gap(6.0)
            .children(problem(s, k))
            .child(row().px(12.0).child(group_label(label, None, k)))
            .child(sites),
        k,
    )
}

fn local_site(s: &AppState, site: &LocalSite, k: &Kit) -> El {
    let c = &k.c;
    let url = site.url.clone();
    let is_here = site.thread_id.is_some() && site.thread_id == s.selected_thread;
    row()
        .key(format!("browser-site/{}", site.port))
        .role("button")
        .label(format!("Open {}", site.url))
        .tab_stop(k)
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(10.0)
        .radius(7.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .press_fill(c.layer_03)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.open_in_browser(&url);
            s.apply_pending_layout_effects(tx);
        })
        .child(icon(&ICON_GLOBE, 14.0).color(c.icon_muted))
        .child(
            text(site_of(&site.url)).font(k.ty.ui).color(c.text_base).shrink_by(0.0),
        )
        .child(
            text(site.process.clone().unwrap_or_default())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate(),
        )
        .children(
            is_here.then(|| text("This thread").font(k.ty.small).color(c.text_accent).shrink_by(0.0)),
        )
}

/// The page, and what lies over it.
fn stage(s: &AppState, tab: &BrowserTab, k: &Kit) -> El {
    let over = |el: El| el.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let mut stage = col()
        .key("browser-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .fill(k.c.bg_deep)
        .on_layout_tx(|s: &mut AppState, rect: [f32; 4], tx: &mut Tx| {
            let scale = tx.scale();
            if !s.browser_laid_out([rect[2], rect[3]], scale) {
                tx.live_only();
            }
        });
    if let PageLoad::File(file) = &tab.load {
        return stage.child(over(downloaded_file(
            s.environment.environment_id.clone(),
            tab.thread_id.clone(),
            tab.tab_id.clone(),
            file,
            k,
        )));
    }
    let Some(page) = s.browser.page() else {
        return stage.child(over(connecting(k)));
    };
    stage = stage.child(over(page_surface(tab, page)));
    let failed = match (&page.stage, &tab.load) {
        (PageStage::Live, PageLoad::Failed { reason }) => Some(load_failed(tab, reason, page, k)),
        (PageStage::Live, _) => None,
        (stage, _) => page_status(stage, page.is_drawn, k),
    };
    if let Some(failed) = failed {
        return stage
            .child(over(failed.fill(k.c.bg_deep)))
            .children(control_pill(page, k));
    }
    if !page.is_drawn {
        stage = stage.child(over(connecting(k)));
    }
    let fit = page.size.zip(s.browser.room()).map(|(size, room)| page_fit(room, size));
    let is_yours = page.is_yours();
    let agent = page.agent.filter(|_| !is_yours).zip(fit).map(|((at, clicks), (scale, corner))| {
        agent_pointer([corner[0] + at[0] * scale, corner[1] + at[1] * scale], clicks, k)
    });
    let menu = page.menu.as_ref().zip(fit).zip(s.browser.room());
    let menu = menu.filter(|_| is_yours).map(|((menu, fit), room)| select_menu(menu, fit, room, k));
    let dialog = page.control.as_ref().and_then(|control| control.dialog.as_deref());
    let wants_files = page.wants_files.as_ref().filter(|_| is_yours);
    let bar = wants_files
        .map(|request| file_request(s.environment.environment_id.clone(), page, request, k))
        .or_else(|| {
            page.download.as_ref().map(|download| {
                download_bar(
                    s.environment.environment_id.clone(),
                    page.thread_id().to_owned(),
                    page.tab_id().to_owned(),
                    &download.file,
                    k,
                )
            })
        });
    stage
        .children(agent)
        .children(menu)
        .children(problem(s, k).map(|why| {
            why.fill(k.c.layer_01).pin(Some(0.0), Some(0.0), Some(0.0), None)
        }))
        .children(bar)
        .children(control_pill(page, k))
        .children(dialog.filter(|_| is_yours).map(|dialog| dialog_card(page, dialog, k)))
}

fn connecting(k: &Kit) -> El {
    let spinner = loading_spinner(14.0, k.c.text_muted);
    centered_status(Some(spinner), "Loading the page…", None, None, k).key("browser-connecting")
}

fn page_surface(tab: &BrowserTab, page: &OpenPage) -> El {
    el()
        .key(BROWSER_PAGE)
        .role("document")
        .label(format!("Page: {}", tab.label()))
        .pixels_fit(&page.screen, SurfaceFit::Fit)
        .focusable(true)
        .no_focus_ring()
        .pointer_buttons([
            PointerButton::Secondary,
            PointerButton::Middle,
            PointerButton::Back,
            PointerButton::Forward,
        ])
        .on_focus_change(|s: &mut AppState, focused, _| s.browser_page_focused(focused))
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| {
            if drag.phase == rune::Phase::Down {
                tx.focus(BROWSER_PAGE, false);
            } else {
                tx.live_only();
            }
            s.browser_drag(drag, tx.button(), tx.mods());
        })
        .on_pointer_move_local(|s: &mut AppState, at: PointerEvent, tx: &mut Tx| {
            tx.live_only();
            if !at.pressing {
                s.browser_pointer_moved(at.x, at.y, tx.mods());
            }
        })
        .on_wheel(|s: &mut AppState, ev, tx: &mut Tx| {
            tx.live_only();
            s.browser_wheel(&ev)
        })
        .on_key(|s: &mut AppState, ev, tx: &mut Tx| {
            let handled = s.browser_key_down(ev, tx);
            s.apply_pending_layout_effects(tx);
            handled
        })
        .on_key_up(|s: &mut AppState, ev, tx: &mut Tx| {
            tx.live_only();
            s.browser_key_up(ev, tx)
        })
}

/// What stands between the user and the page. `None` while it only connects.
fn page_status(stage: &PageStage, is_drawn: bool, k: &Kit) -> Option<El> {
    let c = &k.c;
    let retry = |label: &'static str| {
        small_button("browser-retry", label, ButtonVariant::Outline)
            .on_press(|s: &mut AppState| s.retry_browser_page())
            .build(k)
    };
    let spinner = || Some(loading_spinner(14.0, c.text_muted));
    let status = match stage {
        PageStage::Connecting | PageStage::Live => return None,
        // The last picture stays, with a note over it.
        PageStage::Lost if is_drawn => return None,
        PageStage::Lost => centered_status(spinner(), "Connecting to the page again…", None, None, k),
        PageStage::NotDrawn => centered_status(
            None,
            "The page doesn’t show",
            Some("The server’s browser is connected, but it sends no picture."),
            Some(retry("Try again")),
            k,
        ),
        PageStage::Refused => centered_status(
            None,
            "You can’t see this page",
            Some("The server turned this sign-in down."),
            Some(retry("Try again")),
            k,
        ),
        PageStage::Unavailable(why) => centered_status(
            None,
            "The server’s browser doesn’t start",
            Some(why),
            Some(retry("Try again")),
            k,
        ),
        PageStage::NeedsSetup(setup) => {
            let (what, command) = (
                if setup.libraries {
                    "Its machine lacks libraries that the browser needs. Run this on it:"
                } else {
                    "The browser isn’t installed on its machine. Run this on it:"
                },
                setup.command.clone(),
            );
            let run = col()
                .gap(10.0)
                .items_center()
                .child(
                    text(setup.command.clone())
                        .key("browser-setup-command")
                        .max_w(420.0)
                        .px(10.0)
                        .py(7.0)
                        .radius(7.0)
                        .fill(c.layer_02)
                        .font(k.ty.small.mono())
                        .color(c.text_base)
                        .wrap()
                        .selectable(true),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            small_button("browser-setup-copy", "Copy", ButtonVariant::Outline)
                                .on_press(move |_: &mut AppState, tx: &mut Tx| {
                                    tx.copy(command.clone());
                                })
                                .build(k),
                        )
                        .child(retry("Try again")),
                );
            centered_status(None, "The server’s browser needs setting up", Some(what), Some(run), k)
        }
    };
    Some(status.key("browser-status").center_y())
}

fn load_failed(tab: &BrowserTab, reason: &str, page: &OpenPage, k: &Kit) -> El {
    let again = small_button("browser-try-again", "Try again", ButtonVariant::Outline)
        .disabled(!page.is_yours())
        .on_press(|s: &mut AppState| s.reload_page(false))
        .build(k);
    let title = match site_of(&tab.url) {
        site if site.is_empty() => "The page didn’t load".to_owned(),
        site => format!("{site} didn’t load"),
    };
    centered_status(None, title, Some(load_failure(reason)), Some(again), k)
        .key("browser-load-failed")
        .center_y()
}

fn save_button(
    key: &'static str,
    env_id: String,
    thread_id: String,
    tab_id: String,
    file: &PageFile,
    k: &Kit,
) -> El {
    let file = file.clone();
    small_button(key, "Save…", ButtonVariant::Contrast)
        .on_press(move |_: &mut AppState, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "Save file".into(),
                file_name: Some(file.name.clone()),
                ..Default::default()
            };
            let (env_id, thread_id, tab_id, file) =
                (env_id.clone(), thread_id.clone(), tab_id.clone(), file.clone());
            tx.save_file(options, move |s: &mut AppState, answer, _| match answer {
                Ok(Some(to)) => s.save_page_file_for(&env_id, &thread_id, &tab_id, &file, to),
                Ok(None) => {}
                Err(why) => s.set_error_banner(format!("Couldn’t choose where to save it: {why}")),
            });
        })
        .build(k)
}

/// The address was a file, so there is no page to show.
fn downloaded_file(
    env_id: String,
    thread_id: String,
    tab_id: String,
    file: &PageFile,
    k: &Kit,
) -> El {
    centered_status(
        None,
        file.name.clone(),
        Some("The server downloaded it. Save it to have it on this computer."),
        Some(save_button("browser-file-save", env_id, thread_id, tab_id, file, k)),
        k,
    )
    .key("browser-file")
    .center_y()
}

/// A note at the bottom of the page.
fn note(k: &Kit) -> El {
    elevate_floating(
        row()
            // The page is under it.
            .on_press(|_: &mut AppState| {})
            .max_w_full()
            .pl(12.0)
            .pr(5.0)
            .h(34.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .fill(k.c.layer_01)
            .border(1.0, k.c.border_base),
        k,
    )
}

fn at_bottom(key: &'static str, above: f32, note: El) -> El {
    row()
        .key(key)
        .pin(Some(12.0), None, Some(12.0), Some(12.0 + above))
        .justify_center()
        .child(note)
}

fn note_text(said: impl Into<String>, k: &Kit) -> El {
    text(said.into()).shrink().min_w(0.0).font(k.ty.small).color(k.c.text_base).truncate()
}

/// Who has the page, while that isn't the user.
fn control_pill(page: &OpenPage, k: &Kit) -> Option<El> {
    let c = &k.c;
    if page.stage == PageStage::Lost && page.is_drawn {
        let lost = note(k)
            .pr(12.0)
            .child(loading_spinner(12.0, c.text_muted))
            .child(note_text("Connecting to the page again…", k));
        return Some(at_bottom("browser-lost", 0.0, lost));
    }
    let control = page.control.as_ref().filter(|_| page.stage == PageStage::Live)?;
    let asks = control.dialog.is_some();
    let (ink, said, may_take) = match control.holder {
        _ if !control.can_operate => (c.text_faint, "You can only watch this page", false),
        PageHolder::You => return None,
        _ if asks && control.holder != PageHolder::AnotherViewer => {
            (c.warning.fg, "The page asks something", true)
        }
        PageHolder::Agent => (c.text_accent, "The agent is using this page", true),
        PageHolder::AnotherViewer => (c.warning.fg, "Someone else is using this page", false),
        PageHolder::Nobody => (c.text_faint, "Nobody is using this page", true),
    };
    let take = may_take.then(|| {
        small_button("browser-control-take", "Take control", ButtonVariant::Contrast)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.take_page();
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .shrink_by(0.0)
    });
    let pill = note(k)
        .pr(if may_take { 5.0 } else { 12.0 })
        .child(el().size(7.0, 7.0).radius(3.5).fill(ink).shrink_by(0.0))
        .child(note_text(said, k).role("status"))
        .children(take);
    let above = if page.download.is_some() { 42.0 } else { 0.0 };
    Some(at_bottom("browser-control", above, pill))
}

fn file_request(env_id: String, page: &OpenPage, request: &FileRequest, k: &Kit) -> El {
    let multiple = request.multiple;
    let watch = page.watch();
    let thread_id = page.thread_id().to_owned();
    let tab_id = page.tab_id().to_owned();
    let request_id = request.id.clone();
    let (c_env, c_thread, c_tab, c_req) =
        (env_id.clone(), thread_id.clone(), tab_id.clone(), request_id.clone());
    let choose = small_button("browser-files-choose", "Choose…", ButtonVariant::Contrast)
        .on_press(move |_: &mut AppState, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "Give the page a file".into(),
                ..Default::default()
            };
            let (env_id, thread_id, tab_id, request_id) =
                (env_id.clone(), thread_id.clone(), tab_id.clone(), request_id.clone());
            tx.open_files(options, move |s: &mut AppState, answer, _| match answer {
                Ok(Some(mut paths)) if !paths.is_empty() => {
                    if !multiple {
                        paths.truncate(1);
                    }
                    s.give_page_files_for(&env_id, watch, &thread_id, &tab_id, &request_id, paths);
                }
                Ok(_) => {}
                Err(why) => s.set_error_banner(format!("Couldn’t open the file picker: {why}")),
            });
        })
        .build(k);
    let cancel = small_button("browser-files-cancel", "Cancel", ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState| {
            s.give_page_files_for(&c_env, watch, &c_thread, &c_tab, &c_req, Vec::new());
        })
        .build(k);
    let said = if multiple { "The page asks for files" } else { "The page asks for a file" };
    let bar = note(k)
        .child(note_text(said, k))
        .child(row().gap(4.0).shrink_by(0.0).child(cancel).child(choose));
    at_bottom("browser-files", 0.0, bar)
}

fn download_bar(
    env_id: String,
    thread_id: String,
    tab_id: String,
    file: &PageFile,
    k: &Kit,
) -> El {
    let bar = note(k)
        .child(note_text(format!("Downloaded {}", file.name), k))
        .child(
            row()
                .gap(4.0)
                .center_y()
                .shrink_by(0.0)
                .child(save_button("browser-download-save", env_id, thread_id, tab_id, file, k))
                .child(
                    close_icon_btn(22.0, "Dismiss", k)
                        .key("browser-download-dismiss")
                        .tab_stop(k)
                        .on_press(|s: &mut AppState| s.dismiss_page_download()),
                ),
        );
    at_bottom("browser-download", 0.0, bar)
}

fn agent_pointer(at: [f32; 2], clicks: u32, k: &Kit) -> El {
    // Odd and even clicks have rings of their own, so that each one is seen.
    let ring = (clicks > 0).then(|| {
        let key = if clicks % 2 == 1 { "browser-agent-click/1" } else { "browser-agent-click/0" };
        el()
            .key(key)
            .absolute(-9.0, -10.0)
            .size(22.0, 22.0)
            .radius(11.0)
            .border(1.5, k.c.text_accent.alpha(0.55))
    });
    el()
        .key("browser-agent-pointer")
        .absolute(at[0] - 2.5, at[1] - 2.0)
        .size(16.0, 16.0)
        .inert()
        .children(ring)
        .child(icon(&ICON_POINTER, 16.0).color(k.c.text_accent))
}

/// The list of a select field, which the server's browser can't draw into its pictures.
fn select_menu(menu: &PageMenu, fit: (f32, [f32; 2]), room: [f32; 2], k: &Kit) -> El {
    let c = &k.c;
    let (scale, corner) = fit;
    let [x, y, w, h] = menu.at;
    let (left, top) = (corner[0] + x * scale, corner[1] + y * scale);
    let below = top + h * scale + 2.0;
    let tall = (menu.options.len() as f32 * MENU_ROW_H + 8.0).min(MENU_H).min(room[1] - 8.0);
    let wide = (w * scale).max(140.0).min(room[0] - 8.0);
    let is_above = below + tall > room[1] && top - tall - 2.0 >= 0.0;
    let at_y = if is_above { top - tall - 2.0 } else { below.min(room[1] - tall - 4.0) };
    let rows = menu.options.iter().enumerate().map(|(index, (label, enabled))| {
        let is_chosen = menu.selected == Some(index);
        let option = row()
            .key(format!("browser-option/{index}"))
            .role("option")
            .label(label.clone())
            .a11y_selected(is_chosen)
            .w_full()
            .h(MENU_ROW_H)
            .px(9.0)
            .radius(5.0)
            .center_y()
            .shrink_by(0.0)
            .fill(if is_chosen { c.layer_03 } else { Color::TRANSPARENT })
            .child(
                text(label.clone())
                    .font(k.ty.small)
                    .color(if *enabled { c.text_base } else { c.text_faint })
                    .truncate(),
            );
        if !enabled {
            return option.aria_disabled(true);
        }
        option.cursor(Cursor::Pointer).hover_fill(c.layer_02).on_press(
            move |s: &mut AppState, tx: &mut Tx| {
                s.choose_in_page(index);
                s.apply_pending_layout_effects(tx);
            },
        )
    });
    elevate_floating(
        col()
            .key("browser-select")
            .role("listbox")
            // The page is under it.
            .on_press(|_: &mut AppState| {})
            .absolute(left.clamp(4.0, (room[0] - wide - 4.0).max(4.0)), at_y.max(4.0))
            .size(wide, tall)
            .padding(4.0)
            .radius(k.radius.md)
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .scroll(ScrollSpec::default())
            .children(rows),
        k,
    )
}

/// What the page asks before it goes on. The answer stays between the user and the page.
fn dialog_card(page: &OpenPage, dialog: &PageDialog, k: &Kit) -> El {
    let c = &k.c;
    // Another site than the one on screen may ask for the name and password. The message says which.
    let (title, yes, no) = match dialog.kind.as_str() {
        "auth" => ("Sign in", "Sign in", Some("Cancel")),
        "beforeunload" => ("Leave this page?", "Leave", Some("Stay")),
        "alert" => ("The page says", "OK", None),
        _ => ("The page asks", "OK", Some("Cancel")),
    };
    let message = match dialog.kind.as_str() {
        "beforeunload" => "Changes you made there may not be saved.",
        _ => dialog.message.trim(),
    };
    let field = |edit: &TextEdit, key: &'static str, label: &'static str| {
        let input = TextInput::new(edit)
            .width(None)
            .label(label)
            .on_submit(|s: &mut AppState, tx: &mut Tx| {
                s.answer_page(true);
                s.apply_pending_layout_effects(tx);
            })
            .on_edit(move |s: &mut AppState| s.browser.answer_field(key));
        let input = if key == "browser-dialog-password" { input.secure() } else { input };
        col()
            .w_full()
            .gap(4.0)
            .child(text(label).font(k.ty.small).color(c.text_muted))
            .child(input.build(k).key(key).w_full())
    };
    let fields = match dialog.kind.as_str() {
        "auth" => vec![
            field(&page.name, "browser-dialog-name", "Name"),
            field(&page.password, "browser-dialog-password", "Password"),
        ],
        "prompt" => vec![field(&page.answer, "browser-dialog-answer", "Answer")],
        _ => Vec::new(),
    };
    let answer = |key: &'static str, label: &'static str, accept: bool| {
        Button::new(label)
            .control_size(ControlSize::Small)
            .variant(if accept { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.answer_page(accept);
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .key(key)
    };
    let card = elevate_overlay(
        col()
            .key("browser-dialog-card")
            .role("alertdialog")
            .label(title)
            .w(360.0)
            .max_w_full()
            .padding(16.0)
            .gap(12.0)
            .radius(k.radius.lg)
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .on_key(|s: &mut AppState, ev, tx: &mut Tx| {
                let is_escape = ev.key == Key::Escape;
                if is_escape {
                    s.answer_page(false);
                    s.apply_pending_layout_effects(tx);
                }
                is_escape
            })
            .child(text(title).font(k.ty.body_medium).color(c.text_strong).wrap())
            .children((!message.is_empty()).then(|| {
                col().w_full().max_h(180.0).scroll(ScrollSpec::default()).child(
                    text(message.to_owned()).w_full().font(k.ty.ui).color(c.text_muted).wrap(),
                )
            }))
            .children(fields)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .children(no.map(|no| answer("browser-dialog-no", no, false)))
                    .child(answer("browser-dialog-yes", yes, true)),
            ),
        k,
    );
    col()
        .key("browser-dialog")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .padding(16.0)
        .center()
        .fill(Color::BLACK.alpha(0.35))
        // What is under it waits for the answer.
        .on_press(|_: &mut AppState| {})
        .child(card)
}
