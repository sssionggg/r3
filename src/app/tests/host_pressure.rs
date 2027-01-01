#![forbid(unsafe_code)]

//! Host overload / resource pressure warnings, episode & timed dismissals, per-thread culprit
//! icons, host-freeze event-loop stall toasts, and live Machine Load gauges.

use std::sync::mpsc::Receiver;

use super::harness::{self, click, commands, forget, says, settle, shows};
use super::*;
use crate::client::{ClientCommand, ClientEvent};
use crate::protocol::{
    EnvironmentCapabilities, EnvironmentDescriptor, HostDiskSnapshot, HostPressure,
    HostPressureAgent, HostPressureSevereSince, HostResourcesSnapshot, MacOsMemoryPressure,
    MacOsMemoryState, PendingBackgroundTaskSummary, ServerConfigSnapshot, ServerEventLoopStall,
};

const THR_A: &str = "thr-rune-port";
const THR_B: &str = "thr-relay-reconnect";

fn live_with_caps() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.environment.environment_id = "env-studio".to_owned();
    state.environment.label = "Mac Studio".to_owned();
    state.environment.capabilities.host_pressure = Some(true);
    state.environment.capabilities.thread_force_stop = Some(true);
    state.environment.capabilities.thread_handoff_blocked = Some(true);
    state.environment.capabilities.peer_links = Some(true);
    state.peer_links = vec![crate::protocol::PeerLinkSummary {
        environment_id: "env-nuc".to_owned(),
        label: "NUC".to_owned(),
        ..Default::default()
    }];
    state.active_tab = WorkspaceTab::Chat;
    state.select_thread(THR_A.to_owned());
    let rt = harness::runtime(state);
    forget(&sent);
    (rt, sent)
}

fn cpu_severe(since: Option<u64>, thread_id: Option<&str>) -> HostPressure {
    HostPressure {
        memory: "none".to_owned(),
        cpu: "severe".to_owned(),
        io: "none".to_owned(),
        disk: "none".to_owned(),
        disk_free_bytes: None,
        heaviest_agents: vec![HostPressureAgent {
            thread_id: thread_id.map(str::to_owned),
            agent: "codex".to_owned(),
            memory_bytes: 6_000_000_000,
            cpu_cores: Some(2.0),
        }],
        mac_os_memory: MacOsMemoryState::Absent,
        severe_since: since.map(|cpu| HostPressureSevereSince {
            cpu: Some(cpu),
            ..Default::default()
        }),
    }
}

#[test]
fn toolbar_warning_popover_force_stops_moves_and_dismisses_by_episode() {
    let (mut rt, sent) = live_with_caps();
    assert!(!shows(&rt, "host-pressure-trigger"));

    // Make THR_A idle and movable.
    rt.update(|s, _| {
        let thr = s.thread_by_id_mut(THR_A).unwrap();
        thr.status = "idle".to_owned();
        thr.active_run_id = None;
        thr.pending_background_tasks.clear();
        thr.handoff_blocked = Some(false);
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(cpu_severe(
            Some(1_000),
            Some(THR_A),
        ))));
    });
    settle(&mut rt);

    // Trigger and sidebar culprit icon appear immediately.
    assert!(shows(&rt, "host-pressure-trigger"));
    assert!(shows(&rt, &format!("host-pressure-culprit/{THR_A}")));

    // Clicking the warning button opens the popover with title, explanation, Move, and Force stop.
    click(&mut rt, "host-pressure-trigger");
    assert!(shows(&rt, "host-pressure-popover"));
    assert!(says(&rt, "Mac Studio is overloaded"));
    assert!(says(&rt, "Some tasks are waiting for a free CPU."));
    assert!(says(&rt, "2 cores"));
    assert!(shows(&rt, &format!("host-pressure-move/env-studio/{THR_A}")));
    assert!(shows(&rt, &format!("host-pressure-stop/env-studio/{THR_A}")));

    // Force stop sends ForceStopThread with run_id: None and disables the button while in flight.
    click(&mut rt, &format!("host-pressure-stop/env-studio/{THR_A}"));
    let sent_cmds = commands(&sent);
    assert!(
        sent_cmds.iter().any(|cmd| matches!(
            cmd,
            ClientCommand::ForceStopThread { thread_id, run_id: None } if thread_id == THR_A
        )),
        "expected ForceStopThread without runId, got: {sent_cmds:?}"
    );
    assert!(says(&rt, "Force stopping…"));

    // Dismissing "Until it clears" hides the trigger for episode 1_000.
    click(&mut rt, "host-pressure-dismiss-clear");
    assert!(!shows(&rt, "host-pressure-popover"));
    assert!(!shows(&rt, "host-pressure-trigger"));

    // When the same problem returns in a new episode (90_000), the warning reappears.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(cpu_severe(
            Some(90_000),
            Some(THR_A),
        ))));
    });
    settle(&mut rt);
    assert!(shows(&rt, "host-pressure-trigger"));

    // A calm update clears both the warning and the sidebar culprit icon.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(HostPressure {
            memory: "none".to_owned(),
            cpu: "none".to_owned(),
            io: "none".to_owned(),
            disk: "none".to_owned(),
            ..Default::default()
        })));
    });
    settle(&mut rt);
    assert!(!shows(&rt, "host-pressure-trigger"));
    assert!(!shows(&rt, &format!("host-pressure-culprit/{THR_A}")));
}

#[test]
fn move_button_respects_handoff_blockers_and_older_servers_hide_until_clear() {
    let (mut rt, _sent) = live_with_caps();
    // 1. Server omits severeSince -> "Until it clears" is not offered, timed hides stay offered.
    rt.update(|s, _| {
        let thr = s.thread_by_id_mut(THR_A).unwrap();
        thr.status = "idle".to_owned();
        thr.pending_background_tasks = vec![PendingBackgroundTaskSummary {
            task_id: "bg-1".to_owned(),
            kind: "subagent".to_owned(),
            description: Some("Worker".to_owned()),
            ..Default::default()
        }];
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(cpu_severe(None, Some(THR_A)))));
    });
    settle(&mut rt);
    click(&mut rt, "host-pressure-trigger");
    assert!(!shows(&rt, "host-pressure-dismiss-clear"));
    assert!(shows(&rt, "host-pressure-dismiss-hour"));
    assert!(shows(&rt, "host-pressure-dismiss-tomorrow"));
    assert!(
        !shows(&rt, &format!("host-pressure-move/env-studio/{THR_A}")),
        "pending subagent blocks Move"
    );

    // 2. Clearing subagent tasks still hides Move when host does not advertise threadHandoffBlocked.
    rt.update(|s, _| {
        s.thread_by_id_mut(THR_A).unwrap().pending_background_tasks.clear();
        s.environment.capabilities.thread_handoff_blocked = Some(false);
    });
    settle(&mut rt);
    assert!(!shows(&rt, &format!("host-pressure-move/env-studio/{THR_A}")));

    // 3. Timed 1-hour dismissal hides the trigger immediately.
    click(&mut rt, "host-pressure-dismiss-hour");
    assert!(!shows(&rt, "host-pressure-trigger"));
}

#[test]
fn macos_elevated_memory_warns_and_null_suppresses_memory_warning() {
    let (mut rt, _sent) = live_with_caps();

    // Active macOSMemory warns even when memory is only "elevated".
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(HostPressure {
            memory: "elevated".to_owned(),
            cpu: "none".to_owned(),
            io: "none".to_owned(),
            disk: "none".to_owned(),
            disk_free_bytes: None,
            heaviest_agents: vec![HostPressureAgent {
                thread_id: Some(THR_A.to_owned()),
                agent: "claude".to_owned(),
                memory_bytes: 4_294_967_296,
                cpu_cores: None,
            }],
            mac_os_memory: MacOsMemoryState::Active(MacOsMemoryPressure {
                since: 42_000,
                agent_bytes: Some(5_368_709_120),
            }),
            severe_since: None,
        })));
    });
    settle(&mut rt);
    assert!(shows(&rt, "host-pressure-trigger"));
    assert!(shows(&rt, &format!("host-pressure-culprit/{THR_A}")));
    click(&mut rt, "host-pressure-trigger");
    assert!(says(&rt, "Mac Studio is low on memory"));
    assert!(says(&rt, "5.00 GB"));
    assert!(shows(&rt, "host-pressure-dismiss-clear"));

    // Suppressed macOSMemory (explicit wire `null`) hides memory warning even if severe.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(HostPressure {
            memory: "severe".to_owned(),
            cpu: "none".to_owned(),
            io: "none".to_owned(),
            disk: "none".to_owned(),
            disk_free_bytes: None,
            heaviest_agents: Vec::new(),
            mac_os_memory: MacOsMemoryState::Suppressed,
            severe_since: Some(HostPressureSevereSince {
                memory: Some(42_000),
                ..Default::default()
            }),
        })));
    });
    settle(&mut rt);
    assert!(!shows(&rt, "host-pressure-trigger"));
}

#[test]
fn host_freeze_toast_announces_event_loop_stall_once_per_detected_at() {
    let (mut rt, _sent) = live_with_caps();
    assert!(!shows(&rt, "banner-host-freeze"));

    let stall = ServerEventLoopStall {
        detected_at: "2026-06-01T12:04:00.000Z".to_owned(),
        duration_ms: 4_800,
        load_average: Some(19.2),
        cpu_count: 8,
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            environment: Some(EnvironmentDescriptor {
                environment_id: "env-studio".to_owned(),
                label: "Mac Studio".to_owned(),
                capabilities: EnvironmentCapabilities {
                    host_pressure: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }),
            last_event_loop_stall: Some(stall.clone()),
            ..Default::default()
        })));
    });
    settle(&mut rt);
    assert!(shows(&rt, "banner-host-freeze"));
    assert!(says(&rt, "Mac Studio froze for 5s"));
    assert!(says(&rt, "Its CPU is overloaded (load 19 on 8 cores)."));

    // Dismissing the toast keeps the same stall suppressed across reconnects.
    click(&mut rt, "banner-host-freeze-dismiss");
    assert!(!shows(&rt, "banner-host-freeze"));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            last_event_loop_stall: Some(stall),
            ..Default::default()
        })));
    });
    settle(&mut rt);
    assert!(!shows(&rt, "banner-host-freeze"));

    // A newer stall announces again.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            last_event_loop_stall: Some(ServerEventLoopStall {
                detected_at: "2026-06-01T12:15:00.000Z".to_owned(),
                duration_ms: 3_000,
                load_average: None,
                cpu_count: 8,
            }),
            ..Default::default()
        })));
    });
    settle(&mut rt);
    assert!(shows(&rt, "banner-host-freeze"));
    assert!(says(&rt, "T3 Code on Mac Studio was too busy to answer."));
}

#[test]
fn live_machine_load_gauges_hide_stale_readings_across_disconnect() {
    let (mut rt, _sent) = live_with_caps();
    assert!(!shows(&rt, "card-machine-load"));

    let snap = HostResourcesSnapshot {
        sampled_at: 1000,
        cpu_utilization: Some(0.84),
        cpu_count: 10,
        available_memory_bytes: 4_294_967_296,
        total_memory_bytes: 34_359_738_368,
        disk_free_bytes: Some(21_474_836_480),
        disk_total_bytes: Some(536_870_912_000),
        disks: Some(vec![HostDiskSnapshot {
            mount: "/".to_owned(),
            label: Some("Macintosh HD".to_owned()),
            free_bytes: 21_474_836_480,
            total_bytes: 536_870_912_000,
            is_t3_storage: Some(true),
            is_wsl_drive: None,
        }]),
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostResourcesLoaded(Some(Box::new(snap))));
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(HostPressure {
            memory: "none".to_owned(),
            cpu: "elevated".to_owned(),
            io: "severe".to_owned(),
            disk: "none".to_owned(),
            ..Default::default()
        })));
    });
    settle(&mut rt);
    assert!(shows(&rt, "card-machine-load"));
    assert!(shows(&rt, "card-load-cpu"));
    assert!(shows(&rt, "card-load-mem"));
    assert!(shows(&rt, "card-load-disk"));
    assert!(shows(&rt, "card-load-io"));
    assert!(says(&rt, "84%"));
    assert!(says(&rt, "High wait time"));

    // Connection drops -> stale sample stays hidden even immediately after reconnect until a newer sample lands.
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(false)));
    settle(&mut rt);
    assert!(!shows(&rt, "card-machine-load"));

    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(true)));
    settle(&mut rt);
    assert!(
        !shows(&rt, "card-machine-load"),
        "stale pre-disconnect reading stays hidden until a fresh sample arrives"
    );

    // A fresh sample with a new sampled_at brings Machine Load back.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostResourcesLoaded(Some(Box::new(HostResourcesSnapshot {
            sampled_at: 2000,
            cpu_utilization: Some(0.25),
            cpu_count: 10,
            available_memory_bytes: 17_179_869_184,
            total_memory_bytes: 34_359_738_368,
            disk_free_bytes: Some(107_374_182_400),
            disk_total_bytes: Some(536_870_912_000),
            disks: None,
        }))));
    });
    settle(&mut rt);
    assert!(shows(&rt, "card-machine-load"));
    assert!(says(&rt, "25%"));
}

#[test]
fn multi_machine_overload_aggregates_focused_and_pooled_servers() {
    let (mut state, sent) = harness::live();
    state.environment.environment_id = "env-studio".to_owned();
    state.environment.label = "Mac Studio".to_owned();
    state.environment.capabilities.host_pressure = Some(true);
    state.environment.capabilities.thread_force_stop = Some(true);
    state.environment.capabilities.thread_handoff_blocked = Some(true);
    state.persisted.saved_environments = vec![
        SavedEnvironment {
            id: "env-studio".to_owned(),
            label: "Mac Studio".to_owned(),
            base_url: "http://studio.example.test".to_owned(),
            bearer_token: "tok-studio".to_owned(),
            managed_local: false,
            paired_over_https: false,
        },
        SavedEnvironment {
            id: "env-linux".to_owned(),
            label: "Linux Box".to_owned(),
            base_url: "http://linux.example.test".to_owned(),
            bearer_token: "tok-linux".to_owned(),
            managed_local: false,
            paired_over_https: false,
        },
    ];
    state.active_tab = WorkspaceTab::Chat;
    state.select_thread(THR_A.to_owned());
    let mut rt = harness::runtime(state);
    forget(&sent);

    let send_remote = |rt: &mut Runtime<AppState>, event: ClientEvent| {
        rt.state.other_servers.wires["env-linux"]
            .1
            .send(event)
            .expect("pooled wire active");
        settle(rt);
    };

    send_remote(
        &mut rt,
        ClientEvent::Connected {
            base_url: "http://linux.example.test".to_owned(),
            bearer_token: "tok-linux".to_owned(),
            descriptor: Box::new(EnvironmentDescriptor {
                environment_id: "env-linux".to_owned(),
                label: "Linux Box".to_owned(),
                capabilities: EnvironmentCapabilities {
                    host_pressure: Some(true),
                    thread_force_stop: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }),
            ws_live: true,
            paired_over_https: false,
            via_t3_connect: false,
        },
    );
    send_remote(&mut rt, ClientEvent::SessionLoaded(crate::protocol::AuthSessionState::default()));
    send_remote(
        &mut rt,
        ClientEvent::ShellLoaded(crate::protocol::ShellSnapshot {
            projects: vec![crate::protocol::ProjectShell {
                id: "proj-linux".to_owned(),
                title: "acme/linux".to_owned(),
                ..Default::default()
            }],
            threads: vec![harness::test_thread(THR_B, "proj-linux", "Remote compile")],
            ..Default::default()
        }),
    );

    // Focused server + pooled server both report severe CPU overload.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::HostPressureUpdated(Box::new(cpu_severe(
            Some(1_000),
            Some(THR_A),
        ))));
    });
    settle(&mut rt);
    send_remote(
        &mut rt,
        ClientEvent::HostPressureUpdated(Box::new(HostPressure {
            memory: "none".to_owned(),
            cpu: "severe".to_owned(),
            io: "none".to_owned(),
            disk: "none".to_owned(),
            disk_free_bytes: None,
            heaviest_agents: vec![HostPressureAgent {
                thread_id: Some(THR_B.to_owned()),
                agent: "claude".to_owned(),
                memory_bytes: 3_000_000_000,
                cpu_cores: Some(4.0),
            }],
            mac_os_memory: MacOsMemoryState::Absent,
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(2_000),
                ..Default::default()
            }),
        })),
    );

    assert!(shows(&rt, "host-pressure-trigger"));
    assert!(shows(&rt, &format!("host-pressure-culprit/{THR_B}")));
    click(&mut rt, "host-pressure-trigger");
    assert!(shows(&rt, "host-pressure-machine/env-studio"));
    assert!(shows(&rt, "host-pressure-machine/env-linux"));
    assert!(says(&rt, "Linux Box"));
    assert!(says(&rt, "Remote compile"));
    assert!(says(&rt, "4 cores"));

    // Force-stopping an agent on a pooled server dispatches ForceStopThread over its bridge.
    let _ = commands(&rt.state.other_servers.wires["env-linux"].0);
    click(&mut rt, &format!("host-pressure-stop/env-linux/{THR_B}"));
    let remote_cmds = commands(&rt.state.other_servers.wires["env-linux"].0);
    assert!(
        remote_cmds.iter().any(|cmd| matches!(
            cmd,
            ClientCommand::ForceStopThread { thread_id, run_id: None } if thread_id == THR_B
        )),
        "expected remote ForceStopThread, got: {remote_cmds:?}"
    );

    // Pooled ForceStopFinished clears the in-flight state and announces shared-process outcome.
    send_remote(
        &mut rt,
        ClientEvent::ForceStopFinished {
            thread_id: THR_B.to_owned(),
            result: Ok(crate::protocol::ForceStopOutcome::Shared(2)),
        },
    );
    assert!(says(&rt, "2 other threads"));

    // Pooled server stall also triggers a host-freeze toast naming that machine.
    send_remote(
        &mut rt,
        ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            last_event_loop_stall: Some(ServerEventLoopStall {
                detected_at: "2026-06-01T14:00:00.000Z".to_owned(),
                duration_ms: 6_200,
                load_average: Some(20.0),
                cpu_count: 8,
            }),
            ..Default::default()
        })),
    );
    assert!(shows(&rt, "banner-host-freeze"));
    assert!(says(&rt, "Linux Box froze for 6s"));

    // When Linux Box disconnects, its stale pressure drops out of the warning popover.
    send_remote(&mut rt, ClientEvent::WsStatus(false));
    assert!(!shows(&rt, "host-pressure-machine/env-linux"));
}
