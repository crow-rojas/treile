// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Read-only MCP tools for coding agents (spec D7, plan task 9).
//!
//! Two transports serve the same tools:
//! - `POST /mcp` on the agent's loopback listener (streamable HTTP), reading the agent's own
//!   state in-process; the listener's `Host`/`Origin` guard applies to it (DNS rebinding).
//! - `treile mcp`, a stdio server that reads the local agent's `127.0.0.1:<port>` API.
//!
//! Every tool only reads. Peers' logs are read from the peer's own serve URL, as the fan-out does.
//! Game mode and window rules come in plan tasks 7 and 8; until then `fleet_status` reports
//! them as `null` (unknown), never as "off".

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use treile_core::allowlist::fnmatch;
use treile_core::api::{
    Fleet, FleetEntry, GameModeRole, GameModeSetting, GameModeSource, GameModeStatus, Logs,
    PauseKind, Severity, UnitState,
};

/// Log lines per `unit_logs` call: default and cap. Smaller than the HTTP API's, since the
/// caller is a model's context window.
pub const DEFAULT_LOG_LINES: u32 = 50;
pub const MAX_LOG_LINES: u32 = 500;
/// Each journal line is cut to this many characters.
const MAX_MESSAGE_CHARS: usize = 2000;
const PEER_TIMEOUT: Duration = Duration::from_secs(5);

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where the tools read from: the agent in-process, or the local agent over HTTP.
pub trait Source: Send + Sync + 'static {
    /// `GET /api/v1/fleet`: this machine first, then its peers.
    fn fleet(&self) -> BoxFuture<'_, Result<Fleet, String>>;
    /// Journal lines of a watched unit of this machine.
    fn local_logs<'a>(&'a self, unit: &'a str, lines: u32) -> BoxFuture<'a, Result<Logs, String>>;
}

/// The MCP server: tools over a [`Source`].
#[derive(Clone)]
pub struct TreileMcp {
    source: Arc<dyn Source>,
    peers: reqwest::Client,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
pub struct UnitStatusArgs {
    /// Machine name from fleet_status; omit for every machine.
    #[serde(default)]
    pub machine: Option<String>,
    /// systemd-style glob on the unit name, e.g. "scraper-*.timer" or "user:ci-runner*"; omit for all.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Only units that count as failed.
    #[serde(default)]
    pub failed_only: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnitLogsArgs {
    /// Unit name exactly as unit_status shows it, e.g. "scraper-merge.service" or "user:ci-runner.service".
    pub unit: String,
    /// Machine name; omit for the machine this server runs on.
    #[serde(default)]
    pub machine: Option<String>,
    /// How many of the newest lines (default 50, at most 500).
    #[serde(default)]
    pub lines: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct FleetStatus {
    /// This machine first, then its peers.
    pub machines: Vec<MachineSummary>,
    /// Game mode: heavy agent work paused while the person plays (spec §9). null when no
    /// reachable machine of this fleet takes part in game mode.
    pub game_mode: Option<GameModeSummary>,
    /// Not reported yet (Treile plan task 7). null means unknown.
    pub window_rules: Option<String>,
    /// Everything wrong in the fleet, most urgent first: "danger" pages a person, "warning"
    /// does not. Empty when all is well.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ProblemInfo>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct ProblemInfo {
    /// "danger" or "warning".
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct CheckInfo {
    pub name: String,
    /// "ok", "warn", "fail", or "paused" (stale while game mode is on, on purpose).
    pub status: String,
    /// The writer's own words, or "no report for <age>" when it went quiet.
    pub summary: String,
    /// Seconds since the writer reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_secs: Option<u64>,
    /// Why the report could not be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct GameModeSummary {
    /// "on" or "off". With the deciding machine unreachable, read from its peers: "on" while any
    /// peer is paused (see `problems`).
    pub state: String,
    /// "automatic" (detection decides), "manual" (a person set it; holds until set back to
    /// automatic), or "lease" (read from a paused peer while the deciding machine is unreachable).
    pub source: String,
    /// The machine that detects games and decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_on: Option<String>,
    /// When it last turned on or off, UTC (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// What is paused right now, as "machine: unit (how)". Restored when game mode ends.
    pub paused: Vec<String>,
    /// Pause or restore steps that failed, and why the state may be incomplete.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct MachineSummary {
    pub name: String,
    pub reachable: bool,
    /// Why it is unreachable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    pub units: usize,
    /// Units that count as failed: systemd says failed, or their last result was not success.
    pub failed_units: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_used_percent: Option<f32>,
    /// Docker containers that are not running, or report unhealthy.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub troubled_containers: Vec<String>,
    /// Health checks that programs on the machine report (scrapers, backups, ...).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckInfo>,
    /// Problems the machine's agent had reading its own state.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct UnitStatus {
    pub units: Vec<UnitInfo>,
    /// Machines asked for that did not answer, with the reason.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreachable: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct UnitInfo {
    pub machine: String,
    pub unit: String,
    pub description: String,
    /// systemd ActiveState (active, inactive, failed, activating, ...).
    pub active_state: String,
    pub sub_state: String,
    /// Last Result of a service or timer (success, exit-code, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub failed: bool,
    /// The person allowed restarting it from Treile (not through this server, which only reads).
    pub controllable: bool,
    /// Set when game mode paused this unit on purpose: "timer stopped" or "frozen". It is
    /// restored when game mode ends; not a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_by_game_mode: Option<String>,
    /// When it last entered the active state, UTC (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_since: Option<String>,
    /// Timers: last trigger, UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
    /// Timers: next trigger, UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_run: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct UnitLogs {
    pub machine: String,
    pub unit: String,
    /// Oldest first.
    pub lines: Vec<LogEntry>,
}

#[derive(Debug, Serialize, JsonSchema, PartialEq)]
pub struct LogEntry {
    /// UTC (RFC 3339).
    pub time: String,
    /// syslog priority: 0 emerg ... 3 err, 4 warning, 6 info, 7 debug.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub message: String,
}

#[tool_router(router = tool_router)]
impl TreileMcp {
    pub fn new(source: Arc<dyn Source>) -> Result<TreileMcp, String> {
        let peers = reqwest::Client::builder()
            .timeout(PEER_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("treile/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        Ok(TreileMcp {
            source,
            peers,
            tool_router: Self::tool_router(),
        })
    }

    /// Every machine of the fleet: reachable or not, failed units, CPU and memory.
    #[tool(
        name = "fleet_status",
        description = "Overview of every machine Treile watches: whether its agent answers, which systemd units failed, health checks (scrapers, backups, ... reporting ok, warn or fail), the fleet's problems by severity, CPU and memory use, troubled Docker containers, and game mode (whether heavy work is paused while the person plays, and what is paused). Start here.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn fleet_status(&self) -> Result<Json<FleetStatus>, String> {
        let fleet = self.source.fleet().await?;
        Ok(Json(summarize(&fleet)))
    }

    /// Units, filtered by machine, glob and failure.
    #[tool(
        name = "unit_status",
        description = "systemd services and timers on the fleet's machines: state, last result, failure, last and next timer run (UTC), and whether game mode paused it on purpose. Filter by machine, by a glob on the unit name (e.g. \"scraper-*.timer\"), or failed_only.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn unit_status(
        &self,
        Parameters(args): Parameters<UnitStatusArgs>,
    ) -> Result<Json<UnitStatus>, String> {
        let fleet = self.source.fleet().await?;
        filter_units(&fleet, &args).map(Json)
    }

    /// The newest journal lines of one unit.
    #[tool(
        name = "unit_logs",
        description = "The newest journal lines of one watched unit (default 50, at most 500), oldest first, times in UTC. Only units that unit_status lists.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn unit_logs(
        &self,
        Parameters(args): Parameters<UnitLogsArgs>,
    ) -> Result<Json<UnitLogs>, String> {
        let lines = args
            .lines
            .unwrap_or(DEFAULT_LOG_LINES)
            .clamp(1, MAX_LOG_LINES);
        let fleet = self.source.fleet().await?;
        let me = fleet
            .machines
            .first()
            .ok_or("the agent reported no machine")?;
        let machine = args.machine.as_deref().unwrap_or(&me.name);
        let index = fleet
            .machines
            .iter()
            .position(|m| m.name == machine)
            .ok_or_else(|| format!("unknown machine {machine:?}; fleet_status lists them"))?;
        let logs = if index == 0 {
            self.source.local_logs(&args.unit, lines).await?
        } else {
            peer_logs(&self.peers, &fleet.machines[index], &args.unit, lines).await?
        };
        Ok(Json(UnitLogs {
            machine: machine.to_owned(),
            unit: logs.unit,
            lines: logs
                .lines
                .into_iter()
                .map(|l| LogEntry {
                    time: rfc3339(l.time_usec),
                    priority: l.priority,
                    identifier: l.identifier,
                    message: truncate(l.message),
                })
                .collect(),
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for TreileMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("treile", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Treile watches the machines coding agents run on: systemd services and timers, \
                 their logs, Docker containers and CPU/memory. Every tool only reads. Call \
                 fleet_status first, then unit_status and unit_logs for detail. Times are UTC.",
            )
    }
}

async fn peer_logs(
    client: &reqwest::Client,
    peer: &FleetEntry,
    unit: &str,
    lines: u32,
) -> Result<Logs, String> {
    if !peer.reachable {
        return Err(format!(
            "{} is unreachable: {}",
            peer.name,
            peer.error.as_deref().unwrap_or("no answer")
        ));
    }
    // The unit name goes in one path segment; the peer checks it against its own `watch`.
    let url = format!(
        "{}/api/v1/units/{}/logs?lines={lines}",
        peer.url.trim_end_matches('/'),
        encode_segment(unit)
    );
    let res = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("{}: {e}", peer.name))?;
    let status = res.status();
    if !status.is_success() {
        let detail = res
            .json::<treile_core::api::ApiError>()
            .await
            .map(|e| format!(": {}", e.error))
            .unwrap_or_default();
        return Err(format!("{}: HTTP {status}{detail}", peer.name));
    }
    res.json::<Logs>()
        .await
        .map_err(|e| format!("{}: bad answer: {e}", peer.name))
}

pub fn summarize(fleet: &Fleet) -> FleetStatus {
    let machines = fleet
        .machines
        .iter()
        .map(|entry| {
            let m = entry.machine.as_ref();
            let metrics = m.and_then(|m| m.metrics.as_ref());
            MachineSummary {
                name: entry.name.clone(),
                reachable: entry.reachable,
                error: entry.error.clone(),
                os: m.map(|m| m.os.to_string()),
                units: m.map_or(0, |m| m.units.len()),
                failed_units: m.map_or_else(Vec::new, |m| {
                    m.units
                        .iter()
                        .filter(|u| u.failed)
                        .map(|u| {
                            format!(
                                "{} ({})",
                                u.name,
                                u.result.as_deref().unwrap_or(&u.active_state)
                            )
                        })
                        .collect()
                }),
                cpu_percent: metrics.map(|x| (x.cpu_percent * 10.0).round() / 10.0),
                memory_used_percent: metrics.and_then(|x| {
                    (x.memory_total_bytes > 0).then(|| {
                        ((x.memory_used_bytes as f64 / x.memory_total_bytes as f64 * 1000.0)
                            .round()
                            / 10.0) as f32
                    })
                }),
                troubled_containers: m.and_then(|m| m.containers.as_ref()).map_or_else(
                    Vec::new,
                    |cs| {
                        cs.iter()
                            .filter(|c| {
                                c.state != "running" || c.health.as_deref() == Some("unhealthy")
                            })
                            .map(|c| format!("{} ({})", c.name, c.status))
                            .collect()
                    },
                ),
                checks: m.map_or_else(Vec::new, |m| {
                    m.checks
                        .iter()
                        .map(|c| CheckInfo {
                            name: c.name.clone(),
                            status: lower(&c.status),
                            summary: c.summary.clone(),
                            age_secs: c.age_secs,
                            error: c.error.clone(),
                        })
                        .collect()
                }),
                errors: m.map_or_else(Vec::new, |m| m.errors.clone()),
            }
        })
        .collect();
    let mut problems: Vec<_> = fleet.problems.iter().collect();
    problems.sort_by_key(|p| p.severity != Severity::Danger);
    FleetStatus {
        machines,
        game_mode: game_mode_summary(fleet),
        window_rules: None,
        problems: problems
            .into_iter()
            .map(|p| ProblemInfo {
                severity: lower(&p.severity),
                message: p.message.clone(),
            })
            .collect(),
    }
}

/// A unit-like enum as its JSON string ("danger", "fail", ...).
fn lower<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn pause_how(kind: PauseKind) -> &'static str {
    match kind {
        PauseKind::StopTimer => "timer stopped",
        PauseKind::Freeze => "frozen",
        PauseKind::EndTask => "task ended",
    }
}

/// The deciding machine's view when it answers; otherwise what the peers say, so a paused
/// fleet never reads as "off" just because the deciding machine is down.
fn game_mode_summary(fleet: &Fleet) -> Option<GameModeSummary> {
    let reporting: Vec<(&str, &GameModeStatus)> = fleet
        .machines
        .iter()
        .filter(|e| e.reachable)
        .filter_map(|e| Some((e.name.as_str(), e.machine.as_ref()?.game_mode.as_ref()?)))
        .collect();
    if reporting.is_empty() {
        return None;
    }
    let mut paused = Vec::new();
    let mut problems = Vec::new();
    for (name, g) in &reporting {
        paused.extend(
            g.paused
                .iter()
                .map(|a| format!("{name}: {} ({})", a.unit, pause_how(a.kind))),
        );
        problems.extend(g.errors.iter().map(|e| format!("{name}: {e}")));
    }
    let decided_on = reporting.iter().find_map(|(_, g)| g.detector.clone());
    let detector = reporting
        .iter()
        .find(|(_, g)| g.role == GameModeRole::Detector)
        .map(|(_, g)| *g);
    let (state, source, since) = match detector {
        Some(d) => (
            on_off(d.state),
            match d.source {
                GameModeSource::Manual => "manual",
                _ => "automatic",
            },
            d.since_ms,
        ),
        None => {
            if let Some(name) = &decided_on {
                problems.push(format!(
                    "{name} decides game mode and does not answer; state read from its peers"
                ));
            }
            match reporting
                .iter()
                .find(|(_, g)| g.state == GameModeSetting::On)
            {
                Some((_, g)) => ("on", "lease", g.since_ms),
                // Nothing paused on the machines that answer.
                None => ("off", "lease", None),
            }
        }
    };
    Some(GameModeSummary {
        state: state.into(),
        source: source.into(),
        decided_on,
        since: since.map(|ms| rfc3339(ms * 1000)),
        paused,
        problems,
    })
}

fn on_off(s: GameModeSetting) -> &'static str {
    match s {
        GameModeSetting::On => "on",
        _ => "off",
    }
}

pub fn filter_units(fleet: &Fleet, args: &UnitStatusArgs) -> Result<UnitStatus, String> {
    if let Some(name) = &args.machine
        && !fleet.machines.iter().any(|m| &m.name == name)
    {
        return Err(format!("unknown machine {name:?}; fleet_status lists them"));
    }
    let mut units = Vec::new();
    let mut unreachable = Vec::new();
    for entry in &fleet.machines {
        if args.machine.as_ref().is_some_and(|m| m != &entry.name) {
            continue;
        }
        let Some(machine) = entry.machine.as_ref().filter(|_| entry.reachable) else {
            unreachable.push(format!(
                "{}: {}",
                entry.name,
                entry.error.as_deref().unwrap_or("no answer")
            ));
            continue;
        };
        units.extend(
            machine
                .units
                .iter()
                .filter(|u| !args.failed_only || u.failed)
                .filter(|u| args.pattern.as_deref().is_none_or(|p| fnmatch(p, &u.name)))
                .map(|u| {
                    let mut info = unit_info(&entry.name, u);
                    info.paused_by_game_mode = machine
                        .game_mode
                        .as_ref()
                        .and_then(|g| g.paused.iter().find(|a| a.unit == u.name))
                        .map(|a| pause_how(a.kind).to_owned());
                    info
                }),
        );
    }
    Ok(UnitStatus { units, unreachable })
}

fn unit_info(machine: &str, u: &UnitState) -> UnitInfo {
    UnitInfo {
        machine: machine.to_owned(),
        unit: u.name.clone(),
        description: u.description.clone(),
        active_state: u.active_state.clone(),
        sub_state: u.sub_state.clone(),
        result: u.result.clone(),
        failed: u.failed,
        controllable: u.controllable,
        paused_by_game_mode: None,
        active_since: u.active_enter_usec.map(rfc3339),
        last_run: u.last_trigger_usec.map(rfc3339),
        next_run: u.next_elapse_usec.map(rfc3339),
    }
}

fn truncate(mut s: String) -> String {
    if let Some((i, _)) = s.char_indices().nth(MAX_MESSAGE_CHARS) {
        s.truncate(i);
        s.push('…');
    }
    s
}

/// Microseconds since the epoch as RFC 3339 UTC with seconds (`2026-12-02T20:00:00Z`).
pub fn rfc3339(usec: u64) -> String {
    let secs = usec / 1_000_000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-to-civil for the proleptic Gregorian calendar.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// [`Source`] for `treile mcp`: the local agent's read-only loopback API.
pub struct LocalAgent {
    base: String,
    client: reqwest::Client,
}

impl LocalAgent {
    pub fn new(port: u16) -> Result<LocalAgent, String> {
        let client = reqwest::Client::builder()
            .timeout(PEER_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(concat!("treile-mcp/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        Ok(LocalAgent {
            base: format!("http://127.0.0.1:{port}"),
            client,
        })
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let res = self
            .client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .map_err(|e| {
                format!(
                    "the Treile agent at {} does not answer ({e}); is `treile agent` running?",
                    self.base
                )
            })?;
        let status = res.status();
        if !status.is_success() {
            let detail = res
                .json::<treile_core::api::ApiError>()
                .await
                .map(|e| format!(": {}", e.error))
                .unwrap_or_default();
            return Err(format!("HTTP {status}{detail}"));
        }
        res.json::<T>()
            .await
            .map_err(|e| format!("bad answer from the agent: {e}"))
    }
}

impl Source for LocalAgent {
    fn fleet(&self) -> BoxFuture<'_, Result<Fleet, String>> {
        Box::pin(self.get("/api/v1/fleet"))
    }

    fn local_logs<'a>(&'a self, unit: &'a str, lines: u32) -> BoxFuture<'a, Result<Logs, String>> {
        Box::pin(async move {
            self.get(&format!(
                "/api/v1/units/{}/logs?lines={lines}",
                encode_segment(unit)
            ))
            .await
            .map_err(|e| format!("{unit}: {e}"))
        })
    }
}

/// Percent-encodes everything but unreserved characters (and `@`), for one URL path segment.
fn encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'@' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `treile mcp`: serve the tools on stdin/stdout until the client closes them.
pub async fn serve_stdio(port: u16) -> Result<(), String> {
    use rmcp::ServiceExt;
    let server = TreileMcp::new(Arc::new(LocalAgent::new(port)?))?;
    let running = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| format!("MCP handshake: {e}"))?;
    running
        .waiting()
        .await
        .map_err(|e| format!("MCP session: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests;
