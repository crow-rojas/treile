// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Each tool through an in-process rmcp client over a duplex pipe, with a fake [`Source`].

use std::sync::Mutex;

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use treile_core::allowlist::Manager;
use treile_core::api::{LogLine, Metrics};
use treile_core::config::Os;

use super::*;

// 2026-12-02T20:00:00Z
const T: u64 = 1_796_241_600_000_000;

fn unit(name: &str, failed: bool, result: &str) -> UnitState {
    UnitState {
        name: name.into(),
        manager: if name.starts_with("user:") {
            Manager::User
        } else {
            Manager::System
        },
        description: format!("{name} description"),
        load_state: "loaded".into(),
        active_state: if failed { "failed" } else { "active" }.into(),
        sub_state: if failed { "failed" } else { "waiting" }.into(),
        result: Some(result.into()),
        exec_main_status: None,
        active_enter_usec: Some(T),
        next_elapse_usec: name.ends_with(".timer").then_some(T + 3_600_000_000),
        last_trigger_usec: name.ends_with(".timer").then_some(T - 3_600_000_000),
        controllable: name.starts_with("scraper-"),
        failed,
    }
}

fn fleet() -> Fleet {
    let machine = treile_core::api::MachineState {
        config_sha256: None,
        name: "crowpc-dev".into(),
        os: Os::Linux,
        version: "0.0.0".into(),
        units: vec![
            unit("scraper-site-a.timer", false, "success"),
            unit("scraper-merge.timer", true, "exit-code"),
            unit("scraper-merge.service", true, "exit-code"),
            unit("orca-serve.service", false, "success"),
            unit("user:ci-runner.timer", false, "success"),
        ],
        game_mode: None,
        metrics: Some(Metrics {
            cpu_percent: 12.34,
            cpus: 8,
            memory_total_bytes: 1000,
            memory_used_bytes: 250,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            uptime_secs: 60,
            load_average: None,
            disks: vec![],
        }),
        containers: Some(vec![
            serde_json::from_value(json!({
                "name": "pg-main", "image": "postgres", "state": "running",
                "status": "Up 3 hours (unhealthy)", "health": "unhealthy"
            }))
            .unwrap(),
            serde_json::from_value(
                json!({"name":"pg-ok","image":"postgres","state":"running","status":"Up"}),
            )
            .unwrap(),
        ]),
        checks: vec![],
        errors: vec![],
    };
    Fleet {
        machines: vec![
            FleetEntry {
                name: "crowpc-dev".into(),
                url: "https://crowpc-dev.tailnet.ts.net".into(),
                reachable: true,
                machine: Some(machine),
                error: None,
                latency_ms: None,
            },
            FleetEntry {
                name: "crowpc".into(),
                url: "https://crowpc.tailnet.ts.net".into(),
                reachable: false,
                machine: None,
                error: Some("no answer within 2000 ms".into()),
                latency_ms: Some(2000),
            },
        ],
        problems: vec![],
    }
}

#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<String>>,
    /// Replaces [`fleet()`] when set.
    fleet: Mutex<Option<Fleet>>,
}

impl Source for Fake {
    fn fleet(&self) -> BoxFuture<'_, Result<Fleet, String>> {
        Box::pin(async { Ok(self.fleet.lock().unwrap().clone().unwrap_or_else(fleet)) })
    }
    fn local_logs<'a>(&'a self, unit: &'a str, lines: u32) -> BoxFuture<'a, Result<Logs, String>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(format!("{unit} {lines}"));
            if unit == "sshd.service" {
                return Err(format!("{unit}: no such unit"));
            }
            Ok(Logs {
                unit: unit.into(),
                lines: vec![LogLine {
                    time_usec: T,
                    priority: Some(3),
                    identifier: Some("python3".into()),
                    pid: Some(1),
                    message: "x".repeat(3000),
                    cursor: "s=1".into(),
                }],
            })
        })
    }
}

/// Starts the server on one end of a pipe and returns a connected client.
async fn client(source: Arc<Fake>) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let server = TreileMcp::new(source).unwrap();
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    ().serve(client_io).await.unwrap()
}

async fn call(
    c: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tool: &'static str,
    args: Value,
) -> (bool, Value) {
    let mut params = CallToolRequestParams::new(tool);
    if let Value::Object(map) = args {
        params = params.with_arguments(map);
    }
    let result = c.call_tool(params).await.unwrap();
    let is_error = result.is_error.unwrap_or(false);
    let value = result.structured_content.clone().unwrap_or_else(|| {
        Value::String(
            result
                .content
                .first()
                .and_then(|c| c.as_text())
                .map(|t| t.text.clone())
                .unwrap_or_default(),
        )
    });
    (is_error, value)
}

#[tokio::test]
async fn lists_three_read_only_tools() {
    let c = client(Arc::new(Fake::default())).await;
    let tools = c.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["fleet_status", "unit_logs", "unit_status"]);
    for t in &tools {
        let read_only = t.annotations.as_ref().and_then(|a| a.read_only_hint);
        assert_eq!(read_only, Some(true), "{}", t.name);
    }
    let info = c.peer_info().unwrap();
    assert_eq!(
        info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("treile")
    );
}

#[tokio::test]
async fn fleet_status_summarizes_every_machine() {
    let c = client(Arc::new(Fake::default())).await;
    let (err, v) = call(&c, "fleet_status", json!({})).await;
    assert!(!err, "{v}");
    let me = &v["machines"][0];
    assert_eq!(me["name"], "crowpc-dev");
    assert_eq!(me["units"], 5);
    assert_eq!(
        me["failed_units"],
        json!([
            "scraper-merge.timer (exit-code)",
            "scraper-merge.service (exit-code)"
        ])
    );
    assert_eq!(me["memory_used_percent"].as_f64().unwrap().round(), 25.0);
    assert_eq!(
        me["troubled_containers"],
        json!(["pg-main (Up 3 hours (unhealthy))"])
    );
    assert_eq!(v["machines"][1]["reachable"], false);
    assert_eq!(v["machines"][1]["error"], "no answer within 2000 ms");
    assert_eq!(v["game_mode"], Value::Null, "no machine here takes part");
    assert!(me.get("checks").is_none() && v.get("problems").is_none());
}

#[tokio::test]
async fn fleet_status_shows_checks_and_problems_danger_first() {
    let mut f = fleet();
    f.machines[0].machine.as_mut().unwrap().checks = vec![treile_core::api::CheckState {
        name: "scraper-a".into(),
        status: treile_core::api::CheckStatus::Fail,
        summary: "no report for 7d 2h".into(),
        at: None,
        age_secs: Some(612_000),
        error: None,
    }];
    f.problems = treile_core::problems::assess(&f, &[], 0);
    let s = super::summarize(&f);
    assert_eq!(s.machines[0].checks[0].status, "fail");
    let severities: Vec<_> = s.problems.iter().map(|p| p.severity.as_str()).collect();
    assert_eq!(severities, ["danger", "danger", "danger", "warning"]);
    assert!(
        s.problems
            .iter()
            .any(|p| p.message == "crowpc-dev: scraper-a failed: no report for 7d 2h")
    );
    assert_eq!(
        s.problems[3].message,
        "crowpc unreachable: no answer within 2000 ms"
    );
}

#[tokio::test]
async fn unit_status_filters_by_glob_machine_and_failure() {
    let c = client(Arc::new(Fake::default())).await;
    let (err, v) = call(
        &c,
        "unit_status",
        json!({"pattern": "scraper-*.timer", "failed_only": true}),
    )
    .await;
    assert!(!err, "{v}");
    let units = v["units"].as_array().unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0]["unit"], "scraper-merge.timer");
    assert_eq!(units[0]["last_run"], "2026-12-02T19:00:00Z");
    assert_eq!(units[0]["next_run"], "2026-12-02T21:00:00Z");
    assert_eq!(
        v["unreachable"],
        json!(["crowpc: no answer within 2000 ms"])
    );

    let (_, v) = call(
        &c,
        "unit_status",
        json!({"machine": "crowpc-dev", "pattern": "user:*"}),
    )
    .await;
    assert_eq!(v["units"].as_array().unwrap().len(), 1);
    assert!(v.get("unreachable").is_none(), "{v}");

    let (err, v) = call(&c, "unit_status", json!({"machine": "ghost"})).await;
    assert!(err);
    assert!(v.to_string().contains("unknown machine"), "{v}");
}

#[tokio::test]
async fn unit_logs_is_bounded_and_reads_only_watched_units() {
    let source = Arc::new(Fake::default());
    let c = client(source.clone()).await;
    let (err, v) = call(
        &c,
        "unit_logs",
        json!({"unit": "scraper-merge.service", "lines": 100_000}),
    )
    .await;
    assert!(!err, "{v}");
    assert_eq!(v["machine"], "crowpc-dev");
    assert_eq!(v["lines"][0]["time"], "2026-12-02T20:00:00Z");
    assert_eq!(
        v["lines"][0]["message"].as_str().unwrap().chars().count(),
        2001,
        "cut to 2000 + …"
    );
    let (_, _) = call(&c, "unit_logs", json!({"unit": "user:ci-runner.timer"})).await;
    assert_eq!(
        *source.asked.lock().unwrap(),
        ["scraper-merge.service 500", "user:ci-runner.timer 50"]
    );

    let (err, v) = call(&c, "unit_logs", json!({"unit": "sshd.service"})).await;
    assert!(err && v.to_string().contains("no such unit"), "{v}");
    let (err, v) = call(
        &c,
        "unit_logs",
        json!({"unit": "x.service", "machine": "crowpc"}),
    )
    .await;
    assert!(
        err && v.to_string().contains("crowpc is unreachable"),
        "{v}"
    );
}

#[test]
fn rfc3339_dates() {
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(T), "2026-12-02T20:00:00Z");
    assert_eq!(rfc3339(951_782_400_000_000), "2000-02-29T00:00:00Z");
    assert_eq!(rfc3339(4_107_542_399_000_000), "2100-02-28T23:59:59Z");
}

fn paused(kind: PauseKind, unit: &str) -> treile_core::api::PauseAction {
    treile_core::api::PauseAction {
        kind,
        unit: unit.into(),
    }
}

fn peer_on() -> GameModeStatus {
    GameModeStatus {
        role: GameModeRole::Peer,
        state: GameModeSetting::On,
        source: GameModeSource::Peer,
        detector: Some("crowpc".into()),
        since_ms: Some(T / 1000),
        lease_until_ms: Some(T / 1000 + 300_000),
        paused: vec![
            paused(PauseKind::Freeze, "scraper-merge.service"),
            paused(PauseKind::StopTimer, "scraper-site-a.timer"),
        ],
        errors: vec![],
    }
}

/// crowpc-dev paused by game mode while crowpc, which decides, does not answer.
fn paused_fleet() -> Fleet {
    let mut f = fleet();
    f.machines[0].machine.as_mut().unwrap().game_mode = Some(peer_on());
    f
}

#[tokio::test]
async fn fleet_status_reports_game_mode_from_the_peers_when_the_detector_is_down() {
    let fake = Fake::default();
    *fake.fleet.lock().unwrap() = Some(paused_fleet());
    let c = client(Arc::new(fake)).await;
    let (err, v) = call(&c, "fleet_status", json!({})).await;
    assert!(!err, "{v}");
    assert_eq!(
        v["game_mode"],
        json!({
            "state": "on",
            "source": "lease",
            "decided_on": "crowpc",
            "since": "2026-12-02T20:00:00Z",
            "paused": [
                "crowpc-dev: scraper-merge.service (frozen)",
                "crowpc-dev: scraper-site-a.timer (timer stopped)"
            ],
            "problems": ["crowpc decides game mode and does not answer; state read from its peers"]
        })
    );
}

#[tokio::test]
async fn unit_status_marks_units_paused_by_game_mode() {
    let fake = Fake::default();
    *fake.fleet.lock().unwrap() = Some(paused_fleet());
    let c = client(Arc::new(fake)).await;
    let (_, v) = call(&c, "unit_status", json!({"pattern": "scraper-*"})).await;
    let by_name: std::collections::BTreeMap<_, _> = v["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["unit"].as_str().unwrap().to_owned(),
                u["paused_by_game_mode"].clone(),
            )
        })
        .collect();
    assert_eq!(by_name["scraper-site-a.timer"], "timer stopped");
    assert_eq!(by_name["scraper-merge.service"], "frozen");
    assert_eq!(
        by_name["scraper-merge.timer"],
        Value::Null,
        "not paused: absent"
    );
}

#[test]
fn the_detector_decides_when_it_answers() {
    let mut f = paused_fleet();
    f.machines[1] = FleetEntry {
        name: "crowpc".into(),
        url: "https://crowpc.tailnet.ts.net".into(),
        reachable: true,
        machine: Some(treile_core::api::MachineState {
            config_sha256: None,
            name: "crowpc".into(),
            os: Os::Windows,
            version: "0.1.0".into(),
            units: vec![],
            metrics: None,
            containers: None,
            game_mode: Some(GameModeStatus {
                role: GameModeRole::Detector,
                state: GameModeSetting::On,
                source: GameModeSource::Manual,
                detector: Some("crowpc".into()),
                since_ms: Some(T / 1000 + 60_000),
                lease_until_ms: None,
                paused: vec![paused(PauseKind::EndTask, "Batch job")],
                errors: vec!["peer scraper-box: HTTP 403".into()],
            }),
            checks: vec![],
            errors: vec![],
        }),
        error: None,
        latency_ms: Some(20),
    };
    let g = summarize(&f).game_mode.unwrap();
    assert_eq!((g.state.as_str(), g.source.as_str()), ("on", "manual"));
    assert_eq!(g.since.as_deref(), Some("2026-12-02T20:01:00Z"));
    assert_eq!(
        g.paused,
        [
            "crowpc-dev: scraper-merge.service (frozen)",
            "crowpc-dev: scraper-site-a.timer (timer stopped)",
            "crowpc: Batch job (task ended)"
        ]
    );
    assert_eq!(g.problems, ["crowpc: peer scraper-box: HTTP 403"]);

    // Detector off and nothing paused anywhere.
    let gm = f.machines[1]
        .machine
        .as_mut()
        .unwrap()
        .game_mode
        .as_mut()
        .unwrap();
    gm.state = GameModeSetting::Off;
    gm.source = GameModeSource::Auto;
    gm.paused.clear();
    gm.errors.clear();
    f.machines[0].machine.as_mut().unwrap().game_mode = None;
    let g = summarize(&f).game_mode.unwrap();
    assert_eq!((g.state.as_str(), g.source.as_str()), ("off", "automatic"));
    assert!(g.paused.is_empty() && g.problems.is_empty());
}
