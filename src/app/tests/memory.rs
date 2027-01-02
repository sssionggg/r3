#![forbid(unsafe_code)]

//! Bounds, eviction, and leak-prevention regressions for caches and transient UI buffers.

use std::sync::Arc;

use super::harness::{assistant_msg, test_pr, test_thread, user_msg};
use super::*;
use crate::client::ClientEvent;
use crate::protocol::{
    DiffScope, ProjectedSubagent, PullRequestActivity, PullRequestComment, PullRequestDiffResult,
    TimelineItem,
};
use crate::ui::annotate::{AnnotationStroke, AnnotationTool, ImageAnnotationSession};
use crate::webview::InlineHtmlView;

#[test]
fn cached_pr_views_drop_raw_patch_evict_heavy_beyond_six_and_cap_total_at_48() {
    let mut state = AppState::new_with_fixtures();
    state.cached_pr_views.clear();
    state.cached_pr_view_order.clear();

    let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+new\n";

    for i in 1..=55u64 {
        let pr = test_pr("proj-1", "acme/repo", i, &format!("PR #{i}"));
        state.open_pull_request_entry(&pr);
        let key = pr.key();
        state.apply_event(ClientEvent::PullRequestDiffLoaded {
            key: key.clone(),
            diff: PullRequestDiffResult {
                patch: patch.to_owned(),
                truncated: false,
                next_cursor: Some("cur-2".to_owned()),
            },
        });
        state.apply_event(ClientEvent::PullRequestActivityLoaded {
            key: key.clone(),
            activity: PullRequestActivity {
                comments: vec![PullRequestComment {
                    id: format!("c-{i}"),
                    kind: "comment".to_owned(),
                    body: "looks good".to_owned(),
                    author: None,
                    created_at: "2026-01-01T00:00:00Z".to_owned(),
                    url: None,
                    path: None,
                    review_state: None,
                }],
                comment_count: 1,
                review_threads: Vec::new(),
                commits: Vec::new(),
            },
        });
        // Active PR view stores compact metadata (`PrDiffMeta`) and parsed `diff_state`.
        let active = state.active_pr_view.as_ref().expect("active pr");
        assert_eq!(active.diff, Some(PrDiffMeta { truncated: false, has_more: true }));
        assert_eq!(active.diff_state.files().len(), 1);
    }

    assert!(
        state.cached_pr_views.len() <= 48,
        "cached PR views must stay bounded: {}",
        state.cached_pr_views.len()
    );
    let heavy_count = state
        .cached_pr_views
        .values()
        .filter(|v| v.diff.is_some() || v.activity.is_some() || !v.diff_state.files().is_empty())
        .count();
    assert!(
        heavy_count <= 6,
        "at most 6 cached PR views may retain heavy diff/activity buffers, got {heavy_count}"
    );
}

#[test]
fn hydrated_timelines_cap_at_24_and_pin_selected_and_working_threads() {
    let mut state = AppState::new_with_fixtures();
    state.timelines.clear();
    state.timeline_lru.clear();
    state.timeline_run_ids.clear();
    state.thread_history.clear();
    state.thread_subagents.clear();
    state.threads.clear();

    for i in 0..35usize {
        let tid = format!("thr-{i}");
        let mut t = test_thread(&tid, "proj-1", &format!("Thread {i}"));
        if i == 1 {
            t.status = "running".to_owned();
        }
        state.threads.push(t);
        state.timelines.insert(tid.clone(), vec![user_msg(&format!("u-{i}"), "hello")]);
        state
            .timeline_run_ids
            .insert(tid.clone(), HashMap::from([("r".to_owned(), "u".to_owned())]));
        state.thread_history.insert(
            tid.clone(),
            ThreadHistoryState {
                cursor: Some("c".to_owned()),
                has_more: true,
                loading: false,
                error: None,
                loaded_earlier_pages: 0,
            },
        );
        state.thread_subagents.insert(
            tid.clone(),
            vec![ProjectedSubagent {
                id: "sub-1".to_owned(),
                thread_id: tid.clone(),
                ..ProjectedSubagent::default()
            }],
        );
        state.touch_timeline_lru(&tid);
    }

    state.selected_thread = Some("thr-0".to_owned());
    state.prune_timelines();

    assert_eq!(state.timelines.len(), 24);
    assert!(state.timelines.contains_key("thr-0"), "selected thread must remain pinned");
    assert!(state.timelines.contains_key("thr-1"), "working thread must remain pinned");
    assert!(!state.timelines.contains_key("thr-2"), "oldest unpinned thread must be evicted");
    assert!(!state.timeline_run_ids.contains_key("thr-2"));
    assert!(!state.thread_history.contains_key("thr-2"));
    assert!(!state.thread_subagents.contains_key("thr-2"));
}

#[test]
fn thread_diffs_and_scoped_diffs_enforce_count_and_byte_caps() {
    let mut state = AppState::new_with_fixtures();
    state.thread_diffs.clear();
    state.thread_diff_order.clear();
    state.selected_thread = Some("thr-0".to_owned());

    for i in 0..10usize {
        state.cache_thread_diff(format!("thr-{i}"), format!("diff-{i}"));
    }
    assert_eq!(state.thread_diffs.len(), 6);
    assert!(state.thread_diffs.contains_key("thr-0"), "selected thread diff stays pinned");
    assert!(state.thread_diffs.contains_key("thr-9"));

    // Byte budget (16 MiB) evicts older unpinned large diffs.
    let big = "x".repeat(10 * 1024 * 1024);
    state.selected_thread = Some("thr-big-b".to_owned());
    state.cache_thread_diff("thr-big-a".to_owned(), big.clone());
    state.cache_thread_diff("thr-big-b".to_owned(), big);
    assert!(!state.thread_diffs.contains_key("thr-big-a"));
    assert!(state.thread_diffs.contains_key("thr-big-b"));

    // Scoped diffs follow the same 6-entry / 16 MiB bounds and pin `self.diff_scope`.
    state.scoped_diffs.clear();
    state.scoped_diff_order.clear();
    state.diff_scope = DiffScope::Turn(0);
    for i in 0..10u32 {
        state.cache_scoped_diff(DiffScope::Turn(i), format!("patch-{i}"));
    }
    assert_eq!(state.scoped_diffs.len(), 6);
    assert!(state.scoped_diffs.contains_key(&DiffScope::Turn(0)));
    assert!(state.scoped_diffs.contains_key(&DiffScope::Turn(9)));
}

#[test]
fn attachment_caches_enforce_lru_unique_byte_dedup_and_preview_pinning() {
    let mut state = AppState::new_with_fixtures();
    state.attachment_raw_bytes.clear();
    state.attachment_raw_order.clear();
    state.attachment_previews.clear();
    state.attachment_preview_order.clear();
    state.requested_asset_previews.clear();

    // Sharing one 20 MiB Arc<[u8]> across 10 keys counts once toward the 48 MiB unique budget.
    let shared: Arc<[u8]> = Arc::from(vec![7u8; 20 * 1024 * 1024]);
    for i in 0..10usize {
        state.cache_attachment_raw_bytes(format!("shared-{i}"), Arc::clone(&shared));
    }
    assert_eq!(state.attachment_raw_bytes.len(), 10);

    // Distinct blobs exceeding 48 MiB evict oldest entries.
    let blob_a: Arc<[u8]> = Arc::from(vec![1u8; 20 * 1024 * 1024]);
    let blob_b: Arc<[u8]> = Arc::from(vec![2u8; 20 * 1024 * 1024]);
    state.cache_attachment_raw_bytes("distinct-a".to_owned(), blob_a);
    state.cache_attachment_raw_bytes("distinct-b".to_owned(), blob_b);
    assert!(
        state.attachment_raw_bytes.len() < 12,
        "exceeding 48 MiB unique bytes must evict older entries"
    );

    // Count cap (32 entries) on small distinct blobs.
    state.attachment_raw_bytes.clear();
    state.attachment_raw_order.clear();
    for i in 0..40usize {
        state.cache_attachment_raw_bytes(format!("k-{i}"), vec![i as u8; 16]);
    }
    assert_eq!(state.attachment_raw_bytes.len(), 32);
    assert!(!state.attachment_raw_bytes.contains_key("k-0"));
    assert!(state.attachment_raw_bytes.contains_key("k-39"));

    // Preview cache caps at 96 entries, pins lightbox key, and clears `requested_asset_previews`.
    let dummy_png = rune_codecs::png::encode_rgba8(1, 1, &[255, 0, 0, 255]).unwrap();
    let img = state.image_cache.load_scaled(dummy_png, 64.0, 1.0);
    state.image_lightbox = Some(ImageLightboxState {
        cache_key: "prev-0".to_owned(),
        title: "pinned.png".to_owned(),
        image: img.clone(),
        zoom: 1.0,
        pan: [0.0, 0.0],
    });
    for i in 0..110usize {
        let key = format!("prev-{i}");
        state.requested_asset_previews.insert(key.clone());
        state.cache_attachment_preview(key, img.clone());
    }
    assert_eq!(state.attachment_previews.len(), 96);
    assert!(state.attachment_previews.contains_key("prev-0"), "lightbox preview stays pinned");
    assert!(!state.attachment_previews.contains_key("prev-1"));
    assert!(
        !state.requested_asset_previews.contains("prev-1"),
        "evicted preview must be removable from requested set so it can reload"
    );
}

#[test]
fn html_views_cap_unbacked_views_and_pin_active_thread_artifacts() {
    let mut state = AppState::new_with_fixtures();
    state.html_views.clear();
    state.html_view_order.clear();
    state.requested_html_artifacts.clear();
    state.selected_thread = Some("thr-html".to_owned());
    state.timelines.insert(
        "thr-html".to_owned(),
        vec![TimelineItem::HtmlArtifact {
            id: "item-html-0".to_owned(),
            attachment_id: "att-html-0".to_owned(),
            title: "chart.html".to_owned(),
            height: 240.0,
        }],
    );

    for i in 0..12usize {
        let id = format!("att-html-{i}");
        state.requested_html_artifacts.insert(id.clone());
        let mut view = InlineHtmlView::new(id.clone(), 240.0);
        view.loaded_html = Some(format!("<html>{i}</html>"));
        state.html_views.insert(id.clone(), view);
        state.touch_and_prune_html_views(&id);
    }

    assert_eq!(state.html_views.len(), 6);
    assert!(state.html_views.contains_key("att-html-0"), "active thread HTML artifact stays pinned");
    assert!(!state.html_views.contains_key("att-html-1"));
    assert!(!state.requested_html_artifacts.contains("att-html-1"));
}

#[test]
fn html_artifact_fetches_when_hydrated_from_cache_evicted_or_reconnected() {
    let (mut state, sent) = super::harness::live();
    state.html_views.clear();
    state.html_view_order.clear();
    state.requested_html_artifacts.clear();
    state.media_prefetched_rev.clear();

    let html_item = |att_id: &str, title: &str| TimelineItem::HtmlArtifact {
        id: format!("item-{att_id}"),
        attachment_id: att_id.to_owned(),
        title: title.to_owned(),
        height: 280.0,
    };

    let fetch_html_ids = |rx: &std::sync::mpsc::Receiver<crate::client::ClientCommand>| -> Vec<String> {
        super::harness::commands(rx)
            .into_iter()
            .filter_map(|cmd| match cmd {
                crate::client::ClientCommand::FetchAssetHtml { attachment_id, .. } => {
                    Some(attachment_id)
                }
                _ => None,
            })
            .collect()
    };

    // 1. Selecting a thread whose timeline is hydrated from `cached_thread_pages` (hover/idle
    //    prefetch or disk cache) must immediately dispatch FetchAssetHtml even if the server's
    //    incremental cursor replay produces zero new events.
    let cached_tid = "thr-cached-html".to_owned();
    let mut cached_thr = test_thread(&cached_tid, "proj-1", "Cached HTML thread");
    cached_thr.status = "completed".to_owned();
    state.threads.push(cached_thr);
    state.store_cached_thread_page(
        cached_tid.clone(),
        Arc::new(CachedThreadPage {
            snapshot_sequence: 42,
            items: vec![html_item("att-cached-1", "Benchmark Report")],
            ..Default::default()
        }),
    );
    super::harness::forget(&sent);

    state.select_thread(cached_tid.clone());
    assert!(state.timelines.contains_key(&cached_tid));
    assert_eq!(
        fetch_html_ids(&sent),
        vec!["att-cached-1".to_owned()],
        "selecting a cache-hydrated thread must fetch its HTML artifact immediately"
    );
    assert!(state.html_views.contains_key("att-cached-1"));
    assert!(state.requested_html_artifacts.contains("att-cached-1"));

    // Receiving AssetHtmlLoaded clears requested_html_artifacts and populates loaded_html.
    state.apply_event(ClientEvent::AssetHtmlLoaded {
        attachment_id: "att-cached-1".to_owned(),
        html: "<div>ok</div>".to_owned(),
    });
    assert!(!state.requested_html_artifacts.contains("att-cached-1"));
    assert!(
        state
            .html_views
            .get("att-cached-1")
            .and_then(|v| v.loaded_html.as_deref())
            == Some("<div>ok</div>")
    );

    // 2. Switching away, evicting off-screen HTML views, and returning to the still-hydrated
    //    thread must re-dispatch FetchAssetHtml instead of getting stuck on "Loading preview…".
    let other_tid = state.threads[0].id.clone();
    state.select_thread(other_tid.clone());
    state.prune_html_views(None, 0, 0);
    assert!(!state.html_views.contains_key("att-cached-1"));
    super::harness::forget(&sent);

    state.select_thread(cached_tid.clone());
    assert_eq!(
        fetch_html_ids(&sent),
        vec!["att-cached-1".to_owned()],
        "returning to a thread whose HTML view was evicted must re-fetch the artifact"
    );

    // 3. Subscribing a cache-hydrated side chat must also fetch its HTML artifact.
    let side_tid = "thr-side-html".to_owned();
    let mut side_thr = test_thread(&side_tid, "proj-1", "Side HTML");
    side_thr.lineage = Some(Box::new(crate::protocol::ThreadLineage {
        parent_thread_id: Some(cached_tid.clone()),
        root_thread_id: Some(cached_tid.clone()),
        side_chat: Some(true),
        ..Default::default()
    }));
    state.threads.push(side_thr);
    state.store_cached_thread_page(
        side_tid.clone(),
        Arc::new(CachedThreadPage {
            snapshot_sequence: 7,
            items: vec![html_item("att-side-1", "Side Chart")],
            ..Default::default()
        }),
    );
    super::harness::forget(&sent);

    state.open_side_chat_from_sidebar(&side_tid);
    assert_eq!(
        fetch_html_ids(&sent),
        vec!["att-side-1".to_owned()],
        "opening a cache-hydrated side chat must fetch its HTML artifact"
    );

    // 4. A transient failure while offline/reconnecting recovers automatically on WsStatus(true),
    //    and same-environment reconnect resets stale requested_html_artifacts / media_prefetched_rev.
    state.apply_event(ClientEvent::AssetHtmlFailed {
        attachment_id: "att-side-1".to_owned(),
        error: "disconnected".to_owned(),
    });
    assert!(state.html_views["att-side-1"].error.is_some());
    state.apply_event(ClientEvent::WsStatus(false));
    super::harness::forget(&sent);

    state.apply_event(ClientEvent::WsStatus(true));
    let retried = fetch_html_ids(&sent);
    assert!(
        retried.iter().any(|id| id == "att-side-1"),
        "WsStatus(true) must clear transient errors and retry open HTML artifacts, got {retried:?}"
    );
    assert!(state.html_views["att-side-1"].error.is_none());

    state.requested_html_artifacts.insert("att-stale".to_owned());
    state.requested_asset_previews.insert("img-stale".to_owned());
    state.reset_server_session_state(true);
    assert!(
        state.requested_html_artifacts.is_empty(),
        "same-environment session reset must clear in-flight HTML requests"
    );
    assert!(
        state.requested_asset_previews.is_empty(),
        "same-environment session reset must clear in-flight image requests"
    );
    assert!(
        state.media_prefetched_rev.is_empty(),
        "same-environment session reset must clear media_prefetched_rev"
    );
}

#[test]
fn file_editor_stays_empty_on_view_clears_on_close_and_recaps_clear_on_modal_switch() {
    let mut state = AppState::new_with_fixtures();
    let cwd = state
        .active_workspace_cwd()
        .expect("fixture workspace cwd")
        .to_owned();
    state.selected_file = Some("README.md".to_owned());
    state.selected_file_cwd = Some(cwd.clone());
    state.apply_event(ClientEvent::ProjectFileLoaded {
        cwd,
        relative_path: "README.md".to_owned(),
        contents: "hello world".to_owned(),
        truncated: false,
        read_only: false,
    });
    assert_eq!(state.selected_file_contents.as_ref(), "hello world");
    assert!(
        state.file_editor.text.is_empty(),
        "viewing a file must not duplicate contents into file_editor"
    );

    state.start_editing_file();
    assert_eq!(state.file_editor.text, "hello world");
    state.discard_file_edits();
    assert!(state.file_editor.text.is_empty(), "discarding edits must clear file_editor");

    state.start_editing_file();
    state.close_workspace_file();
    assert!(state.file_editor.text.is_empty(), "closing file must clear file_editor");

    // Switching away from Recap modal releases `recaps.report`.
    state.recaps.report = Some(crate::app::recaps::RecapReport::new(
        crate::app::recaps::RecapKind::Daily,
        jiff::Zoned::now(),
    ));
    state.active_modal = ActiveModal::Recap(crate::app::recaps::RecapKind::Daily);
    state.open_modal(ActiveModal::Settings);
    assert!(state.recaps.report.is_none(), "switching modal must drop recap report");
}

#[test]
fn annotation_u8_stroke_mask_bakes_nondestructively() {
    let state = AppState::new_with_fixtures();
    let w = 24u32;
    let h = 24u32;
    let base = vec![255u8; (w * h * 4) as usize];
    let png = rune_codecs::png::encode_rgba8(w, h, &base).unwrap();
    let preview = state.image_cache.load_scaled(png.clone(), 64.0, 1.0);
    let mut session = ImageAnnotationSession::from_png_bytes(
        "local-1".to_owned(),
        "test.png".to_owned(),
        &png,
        preview,
    )
    .expect("decode png");

    // Horizontal pen stroke across the center row + highlight stroke near bottom.
    session.strokes.push(AnnotationStroke {
        tool: AnnotationTool::Pen,
        rgba: [239, 68, 68, 255],
        width_norm: 0.08,
        points: vec![[0.15, 0.5], [0.85, 0.5]],
    });
    session.strokes.push(AnnotationStroke {
        tool: AnnotationTool::Highlight,
        rgba: [250, 204, 21, 110],
        width_norm: 0.12,
        points: vec![[0.2, 0.8], [0.8, 0.8]],
    });

    let baked1 = session.bake_png().expect("first bake");
    let baked2 = session.bake_png().expect("second bake");
    assert_eq!(baked1, baked2, "bake_png must be deterministic and non-destructive");

    let decoded = rune_codecs::png::decode_rgba8(&baked1, Default::default()).unwrap();
    // Center pixel (12, 12) must be painted red; corner pixel (0, 0) stays untouched white.
    let center = ((12 * w + 12) * 4) as usize;
    assert_ne!(&decoded.pixels[center..center + 3], &[255, 255, 255]);
    assert_eq!(&decoded.pixels[0..4], &[255, 255, 255, 255]);
}

#[test]
fn memory_warning_and_rest_trim_caches_while_preserving_active_thread() {
    let mut state = AppState::new_with_fixtures();
    state.timelines.clear();
    state.timeline_lru.clear();
    state.thread_diffs.clear();
    state.thread_diff_order.clear();
    state.threads.clear();

    state.selected_thread = Some("thr-mem-0".to_owned());
    for i in 0..8usize {
        let tid = format!("thr-mem-{i}");
        state.threads.push(test_thread(&tid, "proj-1", &format!("Thread {i}")));
        state.timelines.insert(tid.clone(), vec![user_msg(&format!("u-{i}"), "hi")]);
        state.touch_timeline_lru(&tid);
        state.cache_thread_diff(tid, format!("diff-{i}"));
    }

    // Populate cold caches that memory pressure must release.
    for i in 0..10usize {
        let mut view = InlineHtmlView::new(format!("html-{i}"), 200.0);
        view.loaded_html = Some("<html>body</html>".to_owned());
        state.html_views.insert(format!("html-{i}"), view);
        state.html_view_order.push_back(format!("html-{i}"));
        state.pr_link_previews.insert(
            format!("https://github.com/acme/repo/pull/{i}"),
            crate::protocol::PullRequestPreview::default(),
        );
    }

    let mut tx = rune::Tx::default();
    state.handle_visibility(false, &mut tx);
    let _ = state.handle_active_trim(&mut tx);
    let _ = state.handle_rest(&mut tx);
    assert!(state.timelines.contains_key("thr-mem-0"));

    let _ = state.handle_memory_warning(&mut tx);
    assert!(
        state.timelines.contains_key("thr-mem-0"),
        "selected thread timeline must stay pinned under memory warning"
    );
    assert!(
        state.timelines.len() <= 2,
        "memory warning must trim cold timelines, got {}",
        state.timelines.len()
    );
    assert_eq!(state.thread_diffs.len(), 1);
    assert!(state.thread_diffs.contains_key("thr-mem-0"));
    assert!(state.pr_link_previews.is_empty());
    assert!(state.html_views.is_empty());
}

#[test]
fn item_details_byte_budget_lru_and_thread_removed_purge() {
    let mut state = AppState::new_with_fixtures();
    let big = "x".repeat(6 * 1024 * 1024);

    for i in 0..4usize {
        let item_id = format!("cmd-{i}");
        state.show_command_output(&item_id, "thr-a");
        state.apply_event(ClientEvent::TurnItemLoaded {
            item_id: item_id.clone(),
            result: Ok(Some(Box::new(crate::protocol::TurnItemDetail {
                output: Some(big.clone()),
                log: crate::protocol::CommandLog::Whole,
                ..Default::default()
            }))),
        });
        state.hide_command_output(&item_id);
    }
    // 4 × 6 MiB = 24 MiB > 16 MiB closed-detail byte budget, so oldest closed entries evict.
    state.item_details.prune_closed(128, 16 * 1024 * 1024);
    assert!(
        state.item_details.len() <= 2,
        "closed item_details must enforce 16 MiB byte budget, got {} entries",
        state.item_details.len()
    );

    // Removing a thread purges all item details owned by that thread.
    state.show_command_output("cmd-keep", "thr-b");
    state.apply_event(ClientEvent::ThreadRemoved("thr-a".to_owned()));
    assert_eq!(state.item_details.len(), 1);
    assert!(state.item_details.get("cmd-keep").is_some());
}

#[test]
fn lazy_diff_state_defers_parse_when_hidden_and_rebuilds_on_open() {
    let mut state = AppState::new_with_fixtures();
    state.close_right_panel();
    state.thread_workspace_card_open = false;

    let tid = "thr-lazy-diff".to_owned();
    let mut thr = test_thread(&tid, "proj-1", "Lazy diff");
    thr.branch = Some("feat/lazy".into());
    state.threads.push(thr);

    let patch = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn b() { 1 }\n+fn c() {}\n";
    state.vcs_status = None;
    state.cache_thread_diff(tid.clone(), patch.to_owned());
    state.select_thread(tid);

    assert!(
        state.diff_dirty,
        "switching thread while Diff & workspace card are closed must defer unified diff parsing"
    );
    assert!(
        state.diff_state.files().is_empty(),
        "deferred diff_state must not retain parsed FileDiffs while hidden"
    );
    let (_branch, adds, dels) = state.resolved_vcs_changes();
    assert_eq!(adds, 2);
    assert_eq!(dels, 1);

    // Opening the Diff panel parses on demand.
    state.open_right_panel_diff();
    assert!(!state.diff_dirty);
    assert_eq!(state.diff_state.files().len(), 1);
    assert_eq!(state.diff_state.files()[0].additions(), 2);
    assert_eq!(state.diff_state.files()[0].deletions(), 1);
}

#[test]
fn per_turn_memo_hash_isolates_unrelated_turns() {
    use crate::ui::timeline::hash_turn_items;

    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().unwrap_or_else(|| "thr-1".to_owned());
    let turn_a = vec![
        user_msg("u-a", "First question"),
        assistant_msg("a-a", "Answer A\n```rs\nfn a() {}\n```"),
    ];
    let turn_b = vec![
        user_msg("u-b", "Second question"),
        TimelineItem::HtmlArtifact {
            id: "html-b".to_owned(),
            attachment_id: "att-b".to_owned(),
            title: "Chart".to_owned(),
            height: 200.0,
        },
    ];

    let hash_a_initial = hash_turn_items(&state, &tid, &turn_a);
    let hash_b_initial = hash_turn_items(&state, &tid, &turn_b);

    // Interacting with turn B (copying, expanding work group, mounting HTML view) must NOT bust turn A's memo.
    state.copied_message_id = Some("u-b".to_owned());
    state.copied_code_block = Some("u-b:f0".to_owned());
    state.expanded_work_groups.insert("wg-u-b".to_owned());
    let mut view = InlineHtmlView::new("att-b".to_owned(), 260.0);
    view.loaded_html = Some("<p>hi</p>".to_owned());
    state.html_views.insert("att-b".to_owned(), view);

    assert_eq!(
        hash_turn_items(&state, &tid, &turn_a),
        hash_a_initial,
        "state changes on turn B must not invalidate turn A's memo"
    );
    assert_ne!(
        hash_turn_items(&state, &tid, &turn_b),
        hash_b_initial,
        "state changes on turn B must invalidate turn B's memo"
    );
}

#[test]
fn timeline_and_cache_eviction_drop_thread_sequences_and_idle_cache_never_skips_open_sequences() {
    use crate::protocol::CachedThreadPage;

    let mut state = AppState::new_with_fixtures();
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    state.environment.environment_id = "env-mem-seq".to_owned();
    state.timelines.clear();
    state.timeline_lru.clear();
    state.thread_history.clear();
    state.thread_sequences.clear();
    state.cached_thread_pages.clear();
    state.cached_thread_page_order.clear();
    state.threads.clear();

    // 1. Evicting beyond the 24-thread LRU cap drops `thread_sequences` for evicted threads.
    for i in 0..27usize {
        let tid = format!("thr-seq-{i}");
        state.threads.push(test_thread(&tid, "proj-1", &format!("Thread {i}")));
        state
            .timelines
            .insert(tid.clone(), vec![user_msg(&format!("u-{i}"), "hello")]);
        state.thread_sequences.insert(tid.clone(), 100 + i as u64);
        state.touch_timeline_lru(&tid);
    }
    state.selected_thread = Some("thr-seq-0".to_owned());
    state.prune_timelines();
    assert!(
        !state.timelines.contains_key("thr-seq-1"),
        "oldest unpinned thread must be evicted"
    );
    assert!(
        !state.thread_sequences.contains_key("thr-seq-1"),
        "evicted thread must not retain a stale thread_sequences cursor"
    );
    assert_eq!(state.thread_sequences.get("thr-seq-0"), Some(&100));

    // 2. A newer off-screen IdleThreadSnapshotCached for a thread STILL hydrated in `timelines`
    //    must upgrade `timelines` and `thread_sequences` in lockstep so opening it renders fresh
    //    messages immediately without a catch-up jump, while an older/equal snapshot must never
    //    regress `timelines` or `thread_sequences`.
    let newer_offscreen = Arc::new(CachedThreadPage {
        snapshot_sequence: 999,
        items: vec![
            user_msg("u-26", "hello"),
            assistant_msg("a-26-new", "new reply while off-screen"),
        ],
        ..CachedThreadPage::default()
    });
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: "env-mem-seq".to_owned(),
        thread_id: "thr-seq-26".to_owned(),
        page: newer_offscreen,
    });
    assert_eq!(
        state.thread_sequences.get("thr-seq-26"),
        Some(&999),
        "newer off-screen cached page must advance thread_sequences in lockstep with hydrated timeline"
    );
    assert!(
        state
            .timelines
            .get("thr-seq-26")
            .is_some_and(|items| items.iter().any(|it| it.id() == "a-26-new")),
        "newer off-screen cached page must hydrate into off-screen timelines"
    );
    let older_offscreen = Arc::new(CachedThreadPage {
        snapshot_sequence: 500,
        items: vec![user_msg("u-26", "stale")],
        ..CachedThreadPage::default()
    });
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: "env-mem-seq".to_owned(),
        thread_id: "thr-seq-26".to_owned(),
        page: older_offscreen,
    });
    assert_eq!(
        state.thread_sequences.get("thr-seq-26"),
        Some(&999),
        "older off-screen cached page must never regress thread_sequences"
    );
    assert!(
        state
            .timelines
            .get("thr-seq-26")
            .is_some_and(|items| items.iter().any(|it| it.id() == "a-26-new")),
        "older off-screen cached page must never overwrite fresher hydrated timeline"
    );

    // 3. Memory warning drops unpinned timelines, cached pages, and their thread_sequences while
    //    preserving the pinned active thread's sequence.
    state.store_cached_thread_page(
        "thr-cached-only".to_owned(),
        Arc::new(CachedThreadPage {
            snapshot_sequence: 55,
            items: vec![user_msg("u-c", "cached")],
            ..CachedThreadPage::default()
        }),
    );
    state.thread_sequences.insert("thr-cached-only".to_owned(), 55);
    let mut tx = rune::Tx::default();
    let _ = state.handle_memory_warning(&mut tx);
    assert!(state.timelines.contains_key("thr-seq-0"));
    assert_eq!(state.thread_sequences.get("thr-seq-0"), Some(&100));
    assert!(!state.thread_sequences.contains_key("thr-seq-26"));
    assert!(!state.thread_sequences.contains_key("thr-cached-only"));

    // 4. Newer IdleThreadSnapshotCached landing on an open thread with loaded earlier history
    //    preserves both the earlier pages and any pending optimistic `local-*` user message.
    state.timelines.insert(
        "thr-seq-0".to_owned(),
        vec![
            user_msg("u-earlier", "Earlier turn"),
            user_msg("u-0", "hello"),
            user_msg("local-opt-1", "Optimistic follow-up"),
        ],
    );
    state.thread_history.insert(
        "thr-seq-0".to_owned(),
        ThreadHistoryState {
            has_more: true,
            cursor: Some("cur-oldest".to_owned()),
            loading: false,
            error: None,
            loaded_earlier_pages: 1,
        },
    );
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: "env-mem-seq".to_owned(),
        thread_id: "thr-seq-0".to_owned(),
        page: Arc::new(CachedThreadPage {
            snapshot_sequence: 105,
            items: vec![
                user_msg("u-0", "hello"),
                assistant_msg("a-0", "Fresh reply"),
            ],
            history_cursor: Some("cur-bounded".to_owned()),
            has_more_history: true,
            ..CachedThreadPage::default()
        }),
    });
    assert_eq!(state.thread_sequences.get("thr-seq-0"), Some(&105));
    let ids: Vec<&str> = state
        .timelines
        .get("thr-seq-0")
        .unwrap()
        .iter()
        .map(TimelineItem::id)
        .collect();
    assert_eq!(ids, vec!["u-earlier", "u-0", "a-0", "local-opt-1"]);
    assert_eq!(
        state
            .thread_history
            .get("thr-seq-0")
            .and_then(|h| h.cursor.as_deref()),
        Some("cur-oldest"),
        "merged snapshot must preserve oldest pagination cursor"
    );
}

#[test]
fn evicted_thread_ignores_late_live_deltas_and_unsubscribes_side_streams() {
    use crate::client::{ClientCommand, ServerBridge};
    use crate::protocol::CachedThreadPage;

    let (bridge, cmd_rx) = ServerBridge::recording();
    let drain_cmds = || -> Vec<ClientCommand> { cmd_rx.try_iter().collect() };

    let mut state = AppState::new_with_fixtures();
    state.bridge = Some(bridge);
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    state.environment.environment_id = "env-evict-guard".to_owned();
    state.timelines.clear();
    state.timeline_lru.clear();
    state.thread_sequences.clear();
    state.cached_thread_pages.clear();
    state.cached_thread_page_order.clear();
    state.threads.clear();

    let mut thr_other = test_thread("thr-other", "proj-1", "Other");
    thr_other.status = "completed".to_owned();
    let mut thr_doit = test_thread("thr-doit", "proj-1", "DoiT usage inspection");
    thr_doit.status = "completed".to_owned();
    let mut thr_cached = test_thread("thr-cached", "proj-1", "Cached thread");
    thr_cached.status = "completed".to_owned();
    let mut thr_bg = test_thread("thr-bg-done", "proj-1", "Background work");
    thr_bg.status = "running".to_owned();
    state.threads.push(thr_other);
    state.threads.push(thr_doit);
    state.threads.push(thr_cached);
    state.threads.push(thr_bg);
    state.selected_thread = Some("thr-other".to_owned());

    // 1. Hydrate `thr-doit` atomically with `snapshot_sequence: Some(40)` and mark it as having
    //    a background-launch side subscription.
    state.background_launched_threads.insert("thr-doit".to_owned());
    state.apply_event(ClientEvent::ThreadTimelineLoaded {
        thread_id: "thr-doit".to_owned(),
        items: vec![
            user_msg("u-doit", "Inspect DoiT usage"),
            assistant_msg("a-doit", "Full report"),
        ],
        run_ids: HashMap::new(),
        history_cursor: None,
        has_more_history: false,
        snapshot_sequence: Some(40),
    });
    state.apply_event(ClientEvent::ThreadLaunched("thr-doit".to_owned()));
    assert_eq!(state.thread_sequences.get("thr-doit"), Some(&40));
    assert!(state.background_side_sub_threads.contains("thr-doit"));
    let _ = drain_cmds();

    // 2. Evict `thr-doit` via memory warning -> must drop timeline/sequence AND unsubscribe side sub.
    let mut tx = rune::Tx::default();
    let _ = state.handle_memory_warning(&mut tx);
    assert!(!state.timelines.contains_key("thr-doit"));
    assert!(!state.thread_sequences.contains_key("thr-doit"));
    assert!(!state.background_side_sub_threads.contains("thr-doit"));
    let evict_cmds = drain_cmds();
    assert!(
        evict_cmds
            .iter()
            .any(|c| matches!(c, ClientCommand::UnsubscribeSideThread(tid) if tid == "thr-doit")),
        "evicting a thread must unsubscribe any lingering side stream: {evict_cmds:?}"
    );

    // 3. Simulate in-flight trailing events arriving on the old side stream after eviction
    //    (matching the 0.75s post-completion empty checkpoint that poisoned the timeline into blank).
    state.apply_event(ClientEvent::ThreadSequenceUpdated {
        thread_id: "thr-doit".to_owned(),
        sequence: 47,
    });
    state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: "thr-doit".to_owned(),
        item: Box::new(TimelineItem::Checkpoint {
            id: "chk-empty".to_owned(),
            checkpoint_id: "cp-1".to_owned(),
            scope_id: "root".to_owned(),
            turn_count: 1,
            files_count: 0,
        }),
        run_id: Some("run-1".to_owned()),
    });
    state.apply_event(ClientEvent::ThreadTextDelta {
        thread_id: "thr-doit".to_owned(),
        target: "message".to_owned(),
        id: "a-late".to_owned(),
        mirror_item_id: None,
        chunk: "trailing chunk".to_owned(),
        done: true,
    });
    assert!(
        !state.timelines.contains_key("thr-doit"),
        "late deltas for an evicted thread must NOT fabricate a partial/blank timeline"
    );
    assert!(
        !state.thread_sequences.contains_key("thr-doit"),
        "late ThreadSequenceUpdated for an evicted thread must NOT re-insert a cursor"
    );

    // Reopening `thr-doit` must issue a cold `SelectThread` (fetching `/bounded`), not cursor resume.
    state.select_thread("thr-doit".to_owned());
    let open_cmds = drain_cmds();
    assert!(
        open_cmds
            .iter()
            .any(|c| matches!(c, ClientCommand::SelectThread(tid) if tid == "thr-doit")),
        "reopening evicted thread must request cold full snapshot, got {open_cmds:?}"
    );
    assert!(
        !open_cmds
            .iter()
            .any(|c| matches!(c, ClientCommand::SelectThreadWithCursor { thread_id, .. } if thread_id == "thr-doit")),
        "evicted thread must NOT resume with a poisoned cursor: {open_cmds:?}"
    );

    // 4. Cached-only thread page in `cached_thread_pages` at seq 20 must NOT have its cursor
    //    advanced past 20 or get shadowed by a 1-item `timelines` entry on late live events.
    state.store_cached_thread_page(
        "thr-cached".to_owned(),
        Arc::new(CachedThreadPage {
            snapshot_sequence: 20,
            items: vec![user_msg("u-c", "Cached prompt")],
            ..CachedThreadPage::default()
        }),
    );
    state.thread_sequences.insert("thr-cached".to_owned(), 20);
    state.apply_event(ClientEvent::ThreadSequenceUpdated {
        thread_id: "thr-cached".to_owned(),
        sequence: 25,
    });
    state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: "thr-cached".to_owned(),
        item: Box::new(TimelineItem::Checkpoint {
            id: "chk-c".to_owned(),
            checkpoint_id: "cp-c".to_owned(),
            scope_id: "root".to_owned(),
            turn_count: 1,
            files_count: 0,
        }),
        run_id: Some("run-c".to_owned()),
    });
    assert!(!state.timelines.contains_key("thr-cached"));
    assert_eq!(state.thread_sequences.get("thr-cached"), Some(&20));

    state.select_thread("thr-cached".to_owned());
    let cached_cmds = drain_cmds();
    assert!(
        cached_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::SelectThreadWithCursor {
                thread_id,
                after_sequence: Some(20)
            } if thread_id == "thr-cached"
        )),
        "opening cached-only thread must hydrate cache and resume from seq 20, got {cached_cmds:?}"
    );

    // 5. Completing a background-launched thread unsubscribes its temporary side stream.
    state.background_launched_threads.insert("thr-bg-done".to_owned());
    state.apply_event(ClientEvent::ThreadLaunched("thr-bg-done".to_owned()));
    assert!(state.background_side_sub_threads.contains("thr-bg-done"));
    let _ = drain_cmds();

    let mut done_bg = state.thread_by_id("thr-bg-done").unwrap().clone();
    done_bg.status = "completed".to_owned();
    state.apply_event(ClientEvent::ThreadUpdated(Box::new(done_bg)));
    assert!(!state.background_side_sub_threads.contains("thr-bg-done"));
    let done_cmds = drain_cmds();
    assert!(
        done_cmds
            .iter()
            .any(|c| matches!(c, ClientCommand::UnsubscribeSideThread(tid) if tid == "thr-bg-done")),
        "completing a background-launched thread must close its temporary side stream: {done_cmds:?}"
    );
}
