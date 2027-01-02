#![deny(unsafe_code)]

mod app;
mod client;
mod composer_md;
mod custom;
#[cfg(any(test, debug_assertions))]
mod demo;
mod hub_events;
mod local_server;
#[cfg(test)]
mod perf_bench;
mod protocol;
mod saved_drafts;
mod speech;
mod ssh;
mod storage;
mod t3_connect;
mod terminal_links;
mod terminal_vt;
mod tracked;
mod ui;
mod webview;

use std::sync::OnceLock;
use std::time::Instant;

use rune::{App, AppHandle, AppSpec, Tx, Waker};

static MAIN_APP_HANDLE: OnceLock<AppHandle<AppState>> = OnceLock::new();

use crate::app::{AppState, handle_key};
use crate::ui::view;

pub(crate) type SceneEntry = (&'static str, fn(&mut AppState));

#[cfg(any(test, debug_assertions))]
pub(crate) use crate::demo::scenes::SCENES;

#[cfg(not(any(test, debug_assertions)))]
const SCENES: &[SceneEntry] = &[];

fn setup(s: &mut AppState, waker: Waker) {
    if !cfg!(test) {
        rune::ImageCache::set_gpu_budget(Some(rune::GpuBudget {
            resident: 48 * 1024 * 1024,
            volatile: 64 * 1024 * 1024,
        }));
    }
    let img_waker = waker.clone();
    s.set_image_waker(img_waker);
    s.custom.watch(waker.clone());
    s.custom.panels.set_waker(waker.clone());
    s.master_feed.watch_hub_inbox(waker.clone());
    let speech_waker = waker.clone();
    s.speech.set_waker(speech_waker);
    if let Some(handle) = MAIN_APP_HANDLE.get() {
        s.set_app_handle(handle.clone());
    }
    if let Some(sys) = s.system_bridge.as_ref() {
        let sys_waker = waker.clone();
        sys.set_waker(move || sys_waker());
    }
    if let Some(bridge) = s.bridge.as_ref() {
        let (keys_tx, keys_rx) = std::sync::mpsc::channel();
        webview::watch_quit_key(keys_tx, waker.clone());
        s.alerts.connect(waker.clone());
        bridge.set_waker(move || waker());
        s.set_quit_keys(keys_rx);
    }
}

fn poll(s: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let mut dirty = s.poll_system_bridge();
    dirty |= s.poll_pending_additive_bridge();
    dirty |= s.poll_bridge();
    dirty |= s.poll_other_servers(tx);
    dirty |= s.recaps.poll_share();
    dirty |= s.poll_scratch();
    dirty |= s.poll_master_thread();
    dirty |= s.poll_hub_inbox();
    dirty |= s.poll_workspace_snapshot_refreshes();
    dirty |= s.poll_speech();
    dirty |= s.poll_esc_stop(std::time::Instant::now(), tx);
    dirty |= s.sync_sidebar_search();
    dirty |= s.apply_pending_layout_effects(tx);
    dirty |= s.poll_rename_field(tx);
    dirty |= s.poll_pending_group_toggle(t, tx);
    dirty |= s.approval_cmd_copy.poll(t);
    dirty |= s.approval_code_copy.poll(t);
    dirty |= s.poll_pr_hover_card(t);
    dirty |= s.poll_pr_link_hover_card(t, tx);
    dirty |= s.poll_thread_hover_prefetch(t, tx);
    dirty |= s.poll_pr_page(t, tx);
    dirty |= s.poll_pull_requests(Instant::now(), tx);
    dirty |= s.poll_refresh_spins(t, tx);
    dirty |= s.poll_thread_changes(tx);
    dirty |= s.poll_snooze_wakes(tx);
    dirty |= s.poll_browser(tx);
    dirty |= s.poll_thread_alerts(Instant::now(), tx);
    s.poll_drafts(tx);
    dirty |= s.poll_banners();
    dirty |= s.poll_copied();
    dirty |= s.poll_appearance();
    dirty |= s.poll_quit_hold(Instant::now(), webview::command_key_down(), tx);
    dirty |= s.poll_working_timers(tx);
    dirty |= s.poll_usage_status_bar(Instant::now(), tx);
    dirty |= s.poll_host_pressure_and_resources(Instant::now(), tx);
    dirty |= s.poll_customizations(t, tx);
    s.sync_window_title();
    s.sync_dock_badge();
    dirty
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "ui") {
        std::process::exit(custom::cli::run(&args[1..]));
    }
    if args.first().is_some_and(|arg| arg == "hub") {
        std::process::exit(hub_events::cli::run(&args[1..]));
    }
    if !crate::app::is_headless_cli_invocation() {
        rune::url_schemes(["t3", "r3"]);
        if !rune::single_instance("dev.siong.r3") {
            return;
        }
    }

    let spec = AppSpec {
        min_size: Some((940.0, 620.0)),
        scenes: SCENES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(handle_key),
        ..AppSpec::new("r3", (1360.0, 860.0), || AppState::new(true), view)
    };

    let app = App::new(spec)
        .window_key("main")
        .keep_running()
        .ambient_fps(60.0)
        .unfocused_fps(30.0)
        .release_gpu_when_minimized(std::time::Duration::from_secs(30))
        .on_popup_menu(|s, req, _| s.fallback_popup_menu = Some(req))
        .on_focus(|s, focused, _| s.handle_window_focus(focused))
        .on_visibility(AppState::handle_visibility)
        .on_active_trim(AppState::handle_active_trim)
        .on_rest(AppState::handle_rest)
        .on_memory_warning(AppState::handle_memory_warning)
        .on_power(|s, ev, _| s.handle_power_event(ev))
        .on_network_change(|s, status, _| s.handle_network_change(status))
        .on_close_request(|s, tx| s.handle_close_request(tx))
        .on_reopen(|s, has_visible, tx| s.handle_reopen(has_visible, tx))
        .on_open_url(|s, url, tx| s.handle_open_url(url, tx))
        .on_quit_request_with_reason(|s, reason, _| s.request_quit_with_guard(reason))
        .on_quit(|s, _| {
            s.on_app_quit();
            rune::release_instance();
        })
        .chrome(crate::app::MAIN_WINDOW_CHROME);
    let _ = MAIN_APP_HANDLE.set(app.handle());
    app.run();
}
