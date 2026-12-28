#![forbid(unsafe_code)]

use std::time::Instant;

use rune::{Env, Runtime, Tx};
use rune_kit::Placement;
use rune_kit::diff::{DiffState, parse as parse_diff};

use crate::app::{AppState, ConnectionState, WorkspaceTab, set_diff_mode};
use crate::client::ClientEvent;
use crate::protocol::{
    ProjectShell, ThreadPullRequestLink, ThreadPullRequestSnapshot, ThreadShell, TimelineItem,
    ToolActivityKind,
};
use crate::ui::view;

fn stats_us(mut samples: Vec<u128>) -> (f64, f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    samples.sort_unstable();
    let n = samples.len();
    let mean = samples.iter().sum::<u128>() as f64 / n as f64;
    let p50 = samples[n / 2] as f64;
    let p95 = samples[((n as f64 * 0.95) as usize).min(n - 1)] as f64;
    let p99 = samples[((n as f64 * 0.99) as usize).min(n - 1)] as f64;
    (mean, p50, p95, p99)
}

fn print_metric(name: &str, samples_us: Vec<u128>) {
    let (mean, p50, p95, p99) = stats_us(samples_us);
    let fps = if mean > 0.0 { 1_000_000.0 / mean } else { 0.0 };
    println!(
        "{name:<40} | mean {:>7.2} ms | p50 {:>7.2} ms | p95 {:>7.2} ms | p99 {:>7.2} ms | {:>6.0} fps",
        mean / 1000.0,
        p50 / 1000.0,
        p95 / 1000.0,
        p99 / 1000.0,
        fps
    );
}

fn step_frame(rt: &mut Runtime<AppState>, t: &mut f64, f: impl FnOnce(&mut AppState, &mut Tx)) {
    rt.update(f);
    rt.frame(*t);
    *t += 1.0 / 60.0;
}

fn run_frames(
    rt: &mut Runtime<AppState>,
    t: &mut f64,
    count: usize,
    mut step: impl FnMut(usize, &mut AppState, &mut Tx),
) -> Vec<u128> {
    let mut samples = Vec::with_capacity(count);
    for i in 0..count {
        let start = Instant::now();
        step_frame(rt, t, |s, tx| step(i, s, tx));
        samples.push(start.elapsed().as_micros());
    }
    samples
}

fn bench_frames(
    name: &str,
    rt: &mut Runtime<AppState>,
    t: &mut f64,
    count: usize,
    step: impl FnMut(usize, &mut AppState, &mut Tx),
) {
    print_metric(name, run_frames(rt, t, count, step));
}

fn build_heavy_timeline(thread_idx: usize, turn_count: usize) -> Vec<TimelineItem> {
    let mut items = Vec::with_capacity(turn_count * 4);
    for t in 0..turn_count {
        items.push(TimelineItem::UserMessage {
            id: format!("t{thread_idx}-u-{t}"),
            message_id: format!("t{thread_idx}-u-{t}"),
            text: format!(
                "Optimize batch #{t} in `orders-core-rs` and verify memory usage + p99 latency under 250 concurrent jobs."
            ),
            attachments: Vec::new(),
            timestamp: format!("2026-12-18T14:{:02}:00Z", t % 60),
            automation: None,
        });
        items.push(TimelineItem::Reasoning {
            id: format!("t{thread_idx}-r-{t}"),
            text: format!(
                "Inspecting hot loops for batch #{t}: allocator churn comes from per-frame Vec reallocations and repeated syntax highlighting."
            ),
            streaming: false,
            started_at: Some(format!("2026-12-18T14:{:02}:02Z", t % 60)),
            updated_at: Some(format!("2026-12-18T14:{:02}:04Z", t % 60)),
        });
        items.push(TimelineItem::ToolCall {
            id: format!("t{thread_idx}-tool-{t}"),
            kind: ToolActivityKind::Read,
            title: format!("Read crates/edge/src/router_{t}.rs"),
            detail: Some("Read 184 lines (zero allocations in hot loop)".to_owned()),
            viewed_image_path: None,
            running: false,
            started_at: Some(format!("2026-12-18T14:{:02}:05Z", t % 60)),
            updated_at: Some(format!("2026-12-18T14:{:02}:06Z", t % 60)),
        });
        let code_block = if t % 2 == 0 {
            format!(
                "```rust title=\"crates/edge/src/router_{t}.rs\"\n\
pub fn prune_candidates(quotes: &mut Vec<Quote>, budget_us: u64) -> usize {{\n\
    let mut kept = 0usize;\n\
    for idx in 0..quotes.len() {{\n\
        let q = &quotes[idx];\n\
        if q.expected_out > 0 && q.latency_us <= budget_us {{\n\
            quotes.swap(kept, idx);\n\
            kept += 1;\n\
        }}\n\
    }}\n\
    quotes.truncate(kept);\n\
    kept\n\
}}\n\
```"
            )
        } else {
            format!(
                "```typescript title=\"apps/web/src/components/RouterView_{t}.tsx\"\n\
export function rankRoutes(routes: readonly RouteCandidate[]): RouteCandidate[] {{\n\
  return [...routes]\n\
    .filter((r) => r.outAmount > 0n && !r.stale)\n\
    .sort((a, b) => Number(b.outAmount - a.outAmount));\n\
}}\n\
```"
            )
        };
        items.push(TimelineItem::AssistantMessage {
            id: format!("t{thread_idx}-a-{t}"),
            message_id: format!("t{thread_idx}-a-{t}"),
            text: format!(
                "### Turn {t} Findings\n\n\
Reduced steady-state allocations in `router_{t}.rs` and cached parsed AST chunks.\n\n\
- **Memory**: dropped per-tick arena growth by **64%**\n\
- **Latency**: p99 down from `18.4ms` to `2.1ms`\n\
- **Reference**: see [PR #3819](https://github.com/acme/orders-core-rs/pull/3819)\n\n\
{code_block}\n\n\
Verified cleanly with `cargo test --release`."
            ),
            streaming: false,
            timestamp: format!("2026-12-18T14:{:02}:30Z", t % 60),
            meta: None,
        });
    }
    items
}

fn build_heavy_diff_patch(files: usize, lines_per_file: usize) -> String {
    let mut patch = String::with_capacity(files * lines_per_file * 64);
    for f in 0..files {
        patch.push_str(&format!(
            "diff --git a/crates/core/src/mod_{f}.rs b/crates/core/src/mod_{f}.rs\n\
--- a/crates/core/src/mod_{f}.rs\n\
+++ b/crates/core/src/mod_{f}.rs\n\
@@ -1,{lines_per_file} +1,{lines_per_file} @@\n"
        ));
        for l in 0..lines_per_file {
            match l % 5 {
                0 => patch.push_str(&format!(
                    "-    let old_val_{l} = compute_legacy_quote(pool_{f}, amount + {l});\n"
                )),
                1 => patch.push_str(&format!(
                    "+    let fast_val_{l} = compute_cached_quote(pool_{f}, amount + {l});\n"
                )),
                _ => patch.push_str(&format!(
                    "     acc = acc.saturating_add(step_{l} ^ {f});\n"
                )),
            }
        }
    }
    patch
}

fn build_heavy_state() -> AppState {
    let mut s = AppState::new(false);
    s.theme_override = Some(true);
    s.connection = ConnectionState::Connected {
        base_url: "https://relay.t3.codes".to_owned(),
        ws_live: true,
    };
    s.environment.label = "Demo Mac Studio".to_owned();

    let project_names = [
        "t3code",
        "orders-core-rs",
        "billing-api",
        "edge-router",
        "search-indexer",
        "rune-ui",
        "ghostty-vt",
        "t3-relay",
        "event-stream",
        "payment-adapter",
        "price-quotes",
        "bench-harness",
    ];
    s.projects = project_names
        .iter()
        .enumerate()
        .map(|(i, name)| ProjectShell {
            id: format!("proj-{i}"),
            title: (*name).to_owned(),
            workspace_root: format!("/Users/demo/dev/{name}"),
            ..ProjectShell::default()
        })
        .collect();

    s.threads = (0..250)
        .map(|i| {
            let proj_idx = i % project_names.len();
            let is_busy = i < 6;
            let is_settled = i >= 140;
            let prs = if i % 4 == 0 {
                vec![ThreadPullRequestLink {
                    host: "github.com".to_owned(),
                    repository: format!("acme/{}", project_names[proj_idx]),
                    number: 3800 + i as u64,
                    url: format!("https://github.com/acme/{}/pull/{}", project_names[proj_idx], 3800 + i),
                    source: "created".to_owned(),
                    linked_at: "2026-12-18T14:00:00Z".to_owned(),
                    snapshot: Some(Box::new(ThreadPullRequestSnapshot {
                        state: Some(if i % 8 == 0 { "merged" } else { "open" }.to_owned()),
                        title: Some(format!("Optimize subsystem #{i}")),
                        additions: Some(120 + i),
                        deletions: Some(40),
                        ..Default::default()
                    })),
                }]
            } else {
                Vec::new()
            };
            ThreadShell {
                id: format!("thr-heavy-{i}"),
                project_id: format!("proj-{proj_idx}"),
                title: format!(
                    "{}: improve throughput and memory layout #{i}",
                    project_names[proj_idx]
                ),
                branch: Some(format!("perf/opt-{i}").into()),
                status: if is_busy { "running" } else { "idle" }.to_owned(),
                settled_at: is_settled.then(|| Box::<str>::from("2026-12-18T12:00:00Z")),
                updated_at: format!(
                    "2026-12-18T{:02}:{:02}:00Z",
                    (i / 60) % 24,
                    i % 60
                ),
                pull_requests: prs,
                ..ThreadShell::default()
            }
        })
        .collect();

    // Populate 4 rich 120-item timelines (30 turns x 4 items = 120 items, 30 fenced code blocks each)
    for idx in 0..4 {
        let tid = format!("thr-heavy-{idx}");
        s.timelines.insert(tid, build_heavy_timeline(idx, 30));
    }
    s.selected_thread = Some("thr-heavy-0".to_owned());
    s.active_tab = WorkspaceTab::Chat;
    s
}

#[test]
#[ignore]
fn bench_heavy_workspace() {
    println!("\n=== T3 Desktop Rune Release Benchmark (250 threads, 120-item rich markdown timeline) ===");

    let state = build_heavy_state();
    let t_cold = Instant::now();
    let mut rt = Runtime::new(state, view, (1440.0, 900.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let cold_us = t_cold.elapsed().as_micros();
    println!(
        "{:<40} | {:>7.2} ms (cold Runtime::new + first layout/paint)",
        "A. Initial cold frame",
        cold_us as f64 / 1000.0
    );

    // Warmup frames
    let mut t = 1.0 / 60.0;
    for _ in 0..5 {
        rt.frame(t);
        t += 1.0 / 60.0;
    }

    // B. Composer typing (100 keystrokes, each triggering a full dirty view commit + layout/paint)
    bench_frames("B. Composer keystroke (100 frames)", &mut rt, &mut t, 100, |i, s, _| {
        s.composer.text.push((b'a' + (i % 26) as u8) as char);
    });

    // C. Streaming assistant tokens (120 frames into a 120-item timeline)
    step_frame(&mut rt, &mut t, |s, _| {
        s.apply_event(ClientEvent::ThreadItemUpserted {
            thread_id: "thr-heavy-0".to_owned(),
            item: Box::new(TimelineItem::AssistantMessage {
                id: "stream-live-1".to_owned(),
                message_id: "stream-live-1".to_owned(),
                text: "Streaming analysis:\n\n```rust\n".to_owned(),
                streaming: true,
                timestamp: "now".to_owned(),
                meta: None,
            }),
            run_id: None,
        });
    });
    bench_frames("C. Streaming token delta (120 frames)", &mut rt, &mut t, 120, |i, s, _| {
        let chunk = if i == 60 {
            "```\n\nNext section:\n".to_owned()
        } else if i < 60 {
            format!("let step_{i} = fast_hash(buf[{i}]);\n")
        } else {
            format!("- Verified metric `{i}` stayed under `0.5ms`\n")
        };
        s.apply_event(ClientEvent::ThreadTextDelta {
            thread_id: "thr-heavy-0".to_owned(),
            target: "assistant".to_owned(),
            id: "stream-live-1".to_owned(),
            mirror_item_id: None,
            chunk,
            done: false,
        });
    });

    // D. Hover tooltip toggle (100 frames)
    bench_frames("D. Toolbar hover tooltip (100 frames)", &mut rt, &mut t, 100, |i, s, _| {
        if i % 2 == 0 {
            s.show_tooltip("inspector-toggle", "Toggle right panel", Some("⌥⌘B"), Placement::Bottom);
        } else {
            s.hide_tooltip("inspector-toggle");
        }
    });

    // E. Sidebar row hover across 250 threads (100 frames)
    bench_frames("E. Sidebar row hover (100 frames)", &mut rt, &mut t, 100, |i, s, _| {
        s.sidebar_hovered_thread = Some(format!("thr-heavy-{}", i % 30));
    });
    step_frame(&mut rt, &mut t, |s, _| s.sidebar_hovered_thread = None);

    // F. Thread switching across 4 heavy 120-item threads (60 switches)
    bench_frames("F. Thread switch 120-item (60 switches)", &mut rt, &mut t, 60, |i, s, tx| {
        s.select_thread(format!("thr-heavy-{}", i % 4));
        s.apply_pending_layout_effects(tx);
    });

    // G. Sidebar search filtering across 250 threads (40 queries)
    let queries = [
        "o", "or", "ord", "orde", "order", "orders", "orders-c", "billing", "edge", "opt-1",
    ];
    bench_frames("G. Sidebar search 250 threads (40 frames)", &mut rt, &mut t, 40, |i, s, _| {
        s.search.text = queries[i % queries.len()].to_owned();
        s.sync_sidebar_search();
    });
    step_frame(&mut rt, &mut t, |s, _| {
        s.search.text.clear();
        s.sync_sidebar_search();
    });

    // H. 5,000-line Diff view render + Unified/Split toggles (20 frames)
    let patch = build_heavy_diff_patch(10, 500);
    let t_parse = Instant::now();
    let parsed_diff = DiffState::new(parse_diff(&patch));
    let diff_parse_us = t_parse.elapsed().as_micros();
    step_frame(&mut rt, &mut t, |s, _| {
        s.diff_state = parsed_diff;
        s.open_right_panel_diff();
    });
    println!(
        "{:<40} | {:>7.2} ms (5,000-line unified patch parse)",
        "H0. 5,000-line Diff patch parse",
        diff_parse_us as f64 / 1000.0
    );
    bench_frames("H. 5,000-line Diff Unified/Split (20 fr)", &mut rt, &mut t, 20, |i, s, _| {
        set_diff_mode(s, i % 2 == 1);
    });
    step_frame(&mut rt, &mut t, |s, _| s.close_right_panel());

    // I. Ghostty VT 100KB colored ANSI stream ingest + render
    step_frame(&mut rt, &mut t, |s, _| {
        s.terminal_open = true;
        s.terminal_vt.sync_theme(true);
    });
    let mut ansi_chunk = String::new();
    for line in 0..16 {
        ansi_chunk.push_str(&format!(
            "\x1b[32m   Compiling\x1b[0m \x1b[1morders-core-rs\x1b[0m v0.9.{line} (\x1b[36m/Users/demo/dev/orders\x1b[0m)\r\n"
        ));
    }
    let chunk_bytes = ansi_chunk.as_bytes();
    let t_vt_total = Instant::now();
    let vt_samples = run_frames(&mut rt, &mut t, 100, |_, s, _| {
        s.terminal_vt.feed(chunk_bytes);
    });
    let total_kb = (chunk_bytes.len() * 100) as f64 / 1024.0;
    let total_s = t_vt_total.elapsed().as_secs_f64();
    println!(
        "{:<40} | {:>7.2} KB in {:>6.2} ms ({:.1} MB/s incl. UI frame)",
        "I0. Ghostty VT ANSI throughput",
        total_kb,
        total_s * 1000.0,
        (total_kb / 1024.0) / total_s.max(1e-6)
    );
    print_metric("I. Ghostty VT 1KB ANSI + frame (100 fr)", vt_samples);
}
