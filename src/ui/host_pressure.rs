#![forbid(unsafe_code)]

//! Host overload / resource pressure toolbar warning, popover, per-thread culprit indicator, and
//! live Machine Load gauges matching T3 Code's Electron client (`SidebarHostPressureWarning`,
//! `SidebarThreadHostPressure`, and `ThreadDetailsMachineLoad`).

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, ScrollSpec, Shape, TextStyle, Tx, canvas_with, col, el, icon, row, text};
use rune_kit::{Kit, Placement, Popover};

use crate::app::{AppState, HeavyAgentRow, StrainedHost};
use crate::protocol::{
    HOST_PRESSURE_KINDS, HostPressure, HostPressureHide, HostPressureKind, HostStorageSource,
    can_hide_host_pressure_until_clear, culprit_thread_note, format_bytes_iec,
    host_pressure_explanation, host_pressure_summary, host_pressure_title, macos_memory_message,
    percent_of, summarize_host_storage,
};
use crate::ui::custom;
use crate::ui::theme::{
    CONTROL_H_TOOLBAR, FastHasher, ICON_ALARM_CLOCK, ICON_ALERT_TRIANGLE, ICON_CHECK_CIRCLE,
    ICON_CLOCK_HISTORY, TabStop as _, h_hairline, icon_tooltip, is_dark, meta_font,
    meta_medium_font, num,
};

/// Toolbar trigger button when one or more connected machines have visible host pressure warnings.
/// Renders nothing while all connected machines are calm or dismissed.
pub fn toolbar_warning_button(s: &AppState, k: &Kit) -> Option<El> {
    let now_ms = s.host_pressure_now_ms();
    let strained = s.strained_hosts(now_ms);
    if strained.is_empty() {
        return None;
    }
    let full_title = if strained.len() == 1 {
        let only = &strained[0];
        host_pressure_title(only.kinds[0], Some(&only.label))
    } else {
        let first_kinds: Vec<HostPressureKind> = strained.iter().map(|e| e.kinds[0]).collect();
        host_pressure_summary(&first_kinds)
    };
    let dark = is_dark(k);
    let open = s.host_pressure_popover_open;
    let mut vh = FastHasher::new();
    (dark, open, full_title.as_str()).hash(&mut vh);
    let ver = vh.finish();

    Some(custom::memo("host-pressure-trigger", ver, || {
        let c = &k.c;
        let fill = if open {
            c.warning.fg.alpha(0.22)
        } else {
            c.warning.fg.alpha(0.12)
        };
        let btn = row()
            .role("button")
            .label(full_title.clone())
            .expanded(open)
            .tab_stop(k)
            .size(CONTROL_H_TOOLBAR, CONTROL_H_TOOLBAR)
            .radius(k.radius.sm)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(fill)
            .border(1.0, c.warning.fg.alpha(0.32))
            .hover_fill(c.warning.fg.alpha(0.22))
            .on_press(|s: &mut AppState| s.toggle_host_pressure_popover())
            .child(icon(&ICON_ALERT_TRIANGLE, 14.0).color(c.warning.fg));
        icon_tooltip(
            btn,
            "host-pressure-trigger",
            full_title.clone(),
            None,
            Placement::Bottom,
        )
    }))
}

fn kind_explanations(
    kinds: &[HostPressureKind],
    pressure: Option<&HostPressure>,
    machine_name: Option<&str>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut out = col().w_full().gap(10.0);
    for &kind in kinds {
        let title = host_pressure_title(kind, machine_name);
        let desc = host_pressure_explanation(kind, pressure);
        out = out.child(
            col()
                .w_full()
                .gap(3.0)
                .child(
                    text(title)
                        .w_full()
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .wrap(),
                )
                .child(
                    text(desc)
                        .w_full()
                        .font(meta_font(k))
                        .color(c.text_muted)
                        .wrap(),
                ),
        );
    }
    out
}

fn agent_row(env_id: &str, agent: &HeavyAgentRow, idx: usize, k: &Kit) -> El {
    let c = &k.c;
    let mut r = row()
        .key(format!(
            "host-pressure-agent/{}/{}",
            env_id,
            agent
                .thread_id
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}:{idx}", agent.agent))
        ))
        .w_full()
        .min_h(22.0)
        .gap(6.0)
        .center_y();

    if let Some(tid) = agent.thread_id.as_ref() {
        let env_open = env_id.to_owned();
        let tid_open = tid.clone();
        r = r.child(
            row()
                .key(format!("host-pressure-open/{env_id}/{tid}"))
                .role("button")
                .label(format!("Open thread: {}", agent.display_name))
                .tab_stop(k)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .px(4.0)
                .py(2.0)
                .radius(k.radius.xs)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_host_pressure_thread(&env_open, &tid_open, tx);
                })
                .child(
                    text(agent.display_name.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(meta_medium_font(k))
                        .color(c.text_base)
                        .truncate(),
                ),
        );
    } else {
        r = r.child(
            text(agent.display_name.clone())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .px(4.0)
                .font(meta_font(k))
                .color(c.text_base)
                .truncate(),
        );
    }

    r = r.child(
        num(agent.usage_label.clone(), meta_font(k), c.text_muted).shrink_by(0.0),
    );

    if agent.can_move
        && let Some(tid) = agent.thread_id.as_ref()
    {
        let env_move = env_id.to_owned();
        let tid_move = tid.clone();
        r = r.child(
            row()
                .key(format!("host-pressure-move/{env_id}/{tid}"))
                .role("button")
                .label(format!("Move {} to another machine", agent.display_name))
                .tab_stop(k)
                .h(20.0)
                .px(6.0)
                .radius(k.radius.xs)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.layer_02)
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.move_host_pressure_thread(&env_move, &tid_move, tx);
                })
                .child(
                    text("Move")
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .nowrap(),
                ),
        );
    }

    if agent.can_force_stop
        && let Some(tid) = agent.thread_id.as_ref()
    {
        let env_stop = env_id.to_owned();
        let tid_stop = tid.clone();
        let stopping = agent.is_force_stopping;
        let mut stop_btn = row()
            .key(format!("host-pressure-stop/{env_id}/{tid}"))
            .role("button")
            .label(if stopping {
                format!("Force stopping {}", agent.display_name)
            } else {
                format!("Force stop {}", agent.display_name)
            })
            .h(20.0)
            .px(6.0)
            .radius(k.radius.xs)
            .center()
            .shrink_by(0.0)
            .fill(if stopping { c.layer_01 } else { c.layer_02 })
            .child(
                text(if stopping { "Force stopping…" } else { "Force stop" })
                    .font(k.ty.small_medium)
                    .color(if stopping { c.text_faint } else { c.text_base })
                    .nowrap(),
            );
        if stopping {
            stop_btn = stop_btn.aria_disabled(true);
        } else {
            stop_btn = stop_btn
                .tab_stop(k)
                .cursor(Cursor::Pointer)
                .hover_fill(c.danger.fg.alpha(0.16))
                .on_press(move |s: &mut AppState| {
                    s.force_stop_host_pressure_thread(&env_stop, &tid_stop);
                });
        }
        r = r.child(stop_btn);
    }

    r
}

fn agent_list(entry: &StrainedHost, k: &Kit) -> Option<El> {
    if entry.agents.is_empty() {
        return None;
    }
    let mut list = col().w_full().gap(3.0);
    for (idx, agent) in entry.agents.iter().enumerate() {
        list = list.child(agent_row(&entry.environment_id, agent, idx, k));
    }
    Some(list)
}

fn dismiss_row(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    hide: HostPressureHide,
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .key(key)
        .role("button")
        .label(label)
        .tab_stop(k)
        .w_full()
        .h(26.0)
        .px(8.0)
        .gap(8.0)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState| s.dismiss_host_pressure(hide))
        .child(icon(glyph, 13.0).color(c.icon_muted))
        .child(
            text(label)
                .font(k.ty.ui)
                .color(c.text_base)
                .nowrap(),
        )
}

/// Mounts the host overload warning popover anchored to `host-pressure-trigger`.
pub fn mount_host_pressure_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.host_pressure_popover_open {
        return;
    }
    let strained = s.strained_hosts(s.host_pressure_now_ms());
    if strained.is_empty() {
        return;
    }
    let c = &k.c;
    let mut details = col().key("host-pressure-details").w_full().gap(8.0);
    if strained.len() == 1 {
        let only = &strained[0];
        details = details.child(
            kind_explanations(&only.kinds, Some(&only.pressure), Some(&only.label), k)
                .key("host-pressure-kinds"),
        );
        if let Some(list) = agent_list(only, k) {
            details = details.child(list.key("host-pressure-agents"));
        }
    } else {
        let distinct_kinds: Vec<HostPressureKind> = HOST_PRESSURE_KINDS
            .into_iter()
            .filter(|kind| strained.iter().any(|entry| entry.kinds.contains(kind)))
            .collect();
        details = details.child(
            kind_explanations(&distinct_kinds, None, None, k).key("host-pressure-kinds"),
        );
        for entry in &strained {
            let mut machine_sec = col()
                .key(format!("host-pressure-machine/{}", entry.environment_id))
                .w_full()
                .pt(8.0)
                .gap(4.0)
                .child(
                    text(entry.label.clone())
                        .w_full()
                        .font(meta_medium_font(k))
                        .color(c.text_strong)
                        .truncate(),
                );
            if distinct_kinds.len() > 1 {
                let kind_line = entry
                    .kinds
                    .iter()
                    .map(|&kind| host_pressure_title(kind, None))
                    .collect::<Vec<_>>()
                    .join(" · ");
                machine_sec = machine_sec.child(
                    text(kind_line)
                        .w_full()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                );
            }
            if entry.kinds.contains(&HostPressureKind::Memory)
                && let Some(mac) = entry.pressure.mac_os_memory.active()
            {
                machine_sec = machine_sec.child(
                    text(macos_memory_message(mac))
                        .w_full()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                );
            }
            if let Some(list) = agent_list(entry, k) {
                machine_sec = machine_sec.child(list.key(format!("host-pressure-agents/{}", entry.environment_id)));
            }
            details = details
                .child(h_hairline(k).key(format!("host-pressure-machine-div/{}", entry.environment_id)))
                .child(machine_sec);
        }
    }

    let can_until_clear =
        can_hide_host_pressure_until_clear(strained.iter().map(|entry| &entry.pressure));
    let mut dismiss_col = col()
        .key("host-pressure-dismiss-section")
        .w_full()
        .pt(8.0)
        .gap(2.0)
        .child(
            text("Dismiss notice")
                .px(4.0)
                .pb(2.0)
                .font(k.ty.small)
                .color(c.text_muted),
        );
    if can_until_clear {
        dismiss_col = dismiss_col.child(dismiss_row(
            "host-pressure-dismiss-clear",
            &ICON_CHECK_CIRCLE,
            "Until it clears",
            HostPressureHide::UntilClear,
            k,
        ));
    }
    dismiss_col = dismiss_col
        .child(dismiss_row(
            "host-pressure-dismiss-hour",
            &ICON_CLOCK_HISTORY,
            "For 1 hour",
            HostPressureHide::Hour,
            k,
        ))
        .child(dismiss_row(
            "host-pressure-dismiss-tomorrow",
            &ICON_ALARM_CLOCK,
            "Until tomorrow",
            HostPressureHide::Tomorrow,
            k,
        ));

    let body = col()
        .key("host-pressure-popover")
        .w_full()
        .max_h(440.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .gap(8.0)
        .child(details)
        .child(h_hairline(k).key("host-pressure-dismiss-div"))
        .child(dismiss_col);

    Popover::new("host-pressure-popover-shell")
        .anchor_key("host-pressure-trigger")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(12.0)
        .width(320.0)
        .label("Host overload details")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| s.close_host_pressure_popover())
        .child(body)
        .build_overlay(k, layer);
}

/// Small amber warning icon shown on sidebar rows whose agent is among the heaviest during
/// memory or CPU pressure (mirrors `SidebarThreadHostPressureIcon`).
pub fn thread_culprit_icon(
    s: &AppState,
    server_id: Option<&str>,
    thread_id: &str,
    k: &Kit,
) -> Option<El> {
    let (agent, ranking) = s.thread_host_pressure_culprit(server_id, thread_id)?;
    let note = culprit_thread_note(&agent, ranking);
    let badge = row()
        .role("img")
        .label(note.clone())
        .size(14.0, 14.0)
        .center()
        .shrink_by(0.0)
        .child(icon(&ICON_ALERT_TRIANGLE, 11.5).color(k.c.warning.fg));
    Some(icon_tooltip(
        badge,
        format!("host-pressure-culprit/{thread_id}"),
        note,
        None,
        Placement::Top,
    ))
}

fn pressure_tone_color(level: Option<&str>, k: &Kit) -> Option<Color> {
    match level {
        Some("severe") => Some(k.c.danger.fg),
        Some("elevated") => Some(k.c.warning.fg),
        _ => None,
    }
}

fn load_gauge_bar(fill_pct: Option<u32>, fill_color: Color, track_color: Color) -> El {
    let frac = fill_pct.map(|p| (p.min(100) as f32) / 100.0);
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        if w <= 1.0 || h <= 1.0 {
            return shape;
        }
        let r = h * 0.5;
        shape = shape.rounded_rect([0.0, 0.0, w, h], r, track_color);
        if let Some(f) = frac {
            let fw = (w * f).clamp(0.0, w);
            if fw >= 1.5 {
                shape = shape.rounded_rect([0.0, 0.0, fw, h], r, fill_color);
            }
        }
        shape
    })
    .grow(1.0)
    .min_w(24.0)
    .h(4.0)
}

#[allow(clippy::too_many_arguments)]
fn load_row(
    key: String,
    label: &'static str,
    fill_pct: Option<u32>,
    tone: Option<Color>,
    value: String,
    tooltip: String,
    k: &Kit,
) -> El {
    let c = &k.c;
    let bar_fill = tone.unwrap_or_else(|| c.text_muted.alpha(0.55));
    let val_color = tone.unwrap_or(c.text_muted);
    let label_color = tone.unwrap_or(c.text_faint);
    let r = row()
        .w_full()
        .h(20.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label)
                .w(46.0)
                .shrink_by(0.0)
                .font(meta_font(k))
                .color(label_color)
                .nowrap(),
        )
        .children(fill_pct.map(|_| load_gauge_bar(fill_pct, bar_fill, c.layer_03)))
        .children(fill_pct.is_none().then(|| el().grow(1.0)))
        .child(
            num(value, TextStyle::new(11.0, 500.0).lh(14.0), val_color)
                .shrink_by(0.0),
        );
    icon_tooltip(r, key, tooltip, None, Placement::Left)
}

/// Live CPU, memory, disk, and Disk I/O gauges from `server.getHostResources`, colored by
/// `host_pressure` (mirrors `ThreadDetailsMachineLoad.tsx`).
pub fn machine_load_rows(s: &AppState, key_prefix: &'static str, k: &Kit) -> Option<El> {
    let snapshot = s.fresh_host_resources()?;
    let pressure = s.host_pressure.as_ref();

    let cpu_tone = pressure_tone_color(pressure.map(|p| p.cpu.as_str()), k);
    let cpu_pct = snapshot.cpu_utilization.map(percent_of);
    let cpu_val = cpu_pct.map_or_else(|| "Unavailable".to_owned(), |p| format!("{p}%"));
    let cpu_tip = if cpu_tone.is_some() {
        "Some tasks are waiting for a free CPU.".to_owned()
    } else if snapshot.cpu_count == 1 {
        "1 CPU".to_owned()
    } else {
        format!("{} CPUs", snapshot.cpu_count)
    };

    let used_mem = snapshot
        .total_memory_bytes
        .saturating_sub(snapshot.available_memory_bytes);
    let mem_pct = (snapshot.total_memory_bytes > 0)
        .then(|| percent_of(used_mem as f64 / snapshot.total_memory_bytes as f64));
    let mem_tone = pressure_tone_color(pressure.map(|p| p.memory.as_str()), k);
    let mem_val = format!(
        "{} / {}",
        format_bytes_iec(used_mem),
        format_bytes_iec(snapshot.total_memory_bytes)
    );
    let mem_tip = if mem_tone.is_some() {
        "Agents keep waiting while the system frees up memory.".to_owned()
    } else {
        format!("{} available", format_bytes_iec(snapshot.available_memory_bytes))
    };

    let mut stack = col()
        .key(format!("{key_prefix}-machine-load"))
        .w_full()
        .gap(2.0)
        .child(load_row(
            format!("{key_prefix}-load-cpu"),
            "CPU",
            cpu_pct,
            cpu_tone,
            cpu_val,
            cpu_tip,
            k,
        ))
        .child(load_row(
            format!("{key_prefix}-load-mem"),
            "Memory",
            mem_pct,
            mem_tone,
            mem_val,
            mem_tip,
            k,
        ));

    if let Some(storage) = summarize_host_storage(snapshot) {
        let disk_level = pressure.map(|p| p.disk.as_str());
        let disk_tone = pressure_tone_color(disk_level, k);
        let warning_free = match storage.primary_source {
            HostStorageSource::T3 => Some(
                pressure
                    .and_then(|p| p.disk_free_bytes)
                    .map_or(storage.primary.free_bytes, |pf| {
                        storage.primary.free_bytes.min(pf)
                    }),
            ),
            HostStorageSource::Disks => pressure.and_then(|p| p.disk_free_bytes),
        };
        let disk_tip = match disk_level {
            Some("severe") => match warning_free {
                Some(free) => format!(
                    "Almost out of disk space · {} free. Remove unused worktrees.",
                    format_bytes_iec(free)
                ),
                None => "Almost out of disk space. Remove unused worktrees.".to_owned(),
            },
            Some("elevated") => match warning_free {
                Some(free) => {
                    format!("Running low on disk space · {} free", format_bytes_iec(free))
                }
                None => "Running low on disk space".to_owned(),
            },
            _ => {
                let free = format_bytes_iec(storage.primary.free_bytes);
                let total = format_bytes_iec(storage.primary.total_bytes);
                if storage.disks.len() > 1 {
                    format!(
                        "{free} free of {total} ({}% used · {} disks)",
                        storage.primary.used_percent,
                        storage.disks.len()
                    )
                } else {
                    format!("{free} free of {total} ({}% used)", storage.primary.used_percent)
                }
            }
        };
        let disk_val = format!(
            "{} / {}",
            format_bytes_iec(storage.primary.used_bytes),
            format_bytes_iec(storage.primary.total_bytes)
        );
        stack = stack.child(load_row(
            format!("{key_prefix}-load-disk"),
            "Disk",
            Some(storage.primary.used_percent),
            disk_tone,
            disk_val,
            disk_tip,
            k,
        ));
    }

    let io_level = pressure.map(|p| p.io.as_str());
    if let Some(io_tone) = pressure_tone_color(io_level, k) {
        let io_val = if io_level == Some("severe") {
            "High wait time".to_owned()
        } else {
            "Elevated wait time".to_owned()
        };
        stack = stack.child(load_row(
            format!("{key_prefix}-load-io"),
            "Disk I/O",
            None,
            Some(io_tone),
            io_val,
            "Some tasks are waiting for disk reads or writes.".to_owned(),
            k,
        ));
    }

    Some(stack)
}
