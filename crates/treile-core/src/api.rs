// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! JSON types of the agent API (`/api/v1`, spec §5). Shared by the agent, its peer client and
//! tests; the plugin worker reads the same shapes.
//!
//! Times are microseconds since the Unix epoch (`*_usec`), as systemd and the journal report
//! them; `None` when systemd reports 0 (never happened).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::allowlist::Manager;
use crate::config::Os;

/// State of one backend of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendState {
    Ok,
    /// Working with reduced features; `detail` in [`BackendStatus`] says why.
    Degraded,
    /// Not configured, or not reachable.
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendStatus {
    pub state: BackendState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl BackendStatus {
    pub fn ok() -> Self {
        BackendStatus {
            state: BackendState::Ok,
            detail: None,
        }
    }
    pub fn off(detail: impl Into<String>) -> Self {
        BackendStatus {
            state: BackendState::Off,
            detail: Some(detail.into()),
        }
    }
    pub fn degraded(detail: impl Into<String>) -> Self {
        BackendStatus {
            state: BackendState::Degraded,
            detail: Some(detail.into()),
        }
    }
}

/// `GET /api/v1/health`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub version: String,
    pub machine: String,
    /// Keyed by backend: `systemd`, `systemd_user`, `journal`, ...
    pub backends: BTreeMap<String, BackendStatus>,
}

/// `GET /api/v1/machine`: this machine's live state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MachineState {
    /// sha256 of the agent's parsed fleet.toml (0.2.2 and later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_sha256: Option<String>,
    pub name: String,
    pub os: Os,
    pub version: String,
    /// Watched units that are loaded, sorted by name.
    pub units: Vec<UnitState>,
    /// CPU, memory, disks; `None` when they could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Metrics>,
    /// Docker containers, running or not; `None` when `[docker]` is not configured or the
    /// daemon did not answer (the error is in `errors`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containers: Option<Vec<Container>>,
    /// Game mode on this machine; `None` when it takes no part (spec §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<GameModeStatus>,
    /// Health checks read from `[checks].dir`, sorted by name (0.3 and later; spec, Checks).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckState>,
    /// Problems reading state (a manager that did not answer, ...). Empty when all is well.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// What one check's report says, judged by the agent (spec, Checks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    /// Stale while game mode is on: game mode pauses timers on purpose.
    Paused,
}

/// One health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckState {
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    /// When the writer reported, RFC 3339 as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_secs: Option<u64>,
    /// Why the file could not be used; it never quotes the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Host metrics from `sysinfo` (spec §6). In WSL these are the VM's numbers, not the host's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    /// Use of all CPUs since the previous read, 0 to 100.
    pub cpu_percent: f32,
    pub cpus: usize,
    pub memory_total_bytes: u64,
    pub memory_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub uptime_secs: u64,
    /// 1, 5 and 15 minute load average; absent on Windows, which has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_average: Option<[f64; 3]>,
    pub disks: Vec<Disk>,
}

/// One mounted file system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Disk {
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

/// One Docker container (`GET /containers/json?all=1`), read-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Container {
    /// Without Docker's leading `/`.
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `restarting`, ...
    pub state: String,
    /// Docker's human text, e.g. `Up 3 hours (healthy)`.
    pub status: String,
    /// `healthy`, `unhealthy` or `starting` when the image has a health check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_secs: Option<i64>,
}

/// One systemd unit (spec §6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitState {
    /// As written in `fleet.toml`: `x.service`, or `user:x.service` for the user manager.
    pub name: String,
    pub manager: Manager,
    pub description: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    /// `Result` of services and timers (`success`, `exit-code`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Services: exit status of the main process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_main_status: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_enter_usec: Option<u64>,
    /// Timers: next elapse, wall clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_elapse_usec: Option<u64>,
    /// Timers: last trigger, wall clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_trigger_usec: Option<u64>,
    /// May be started, stopped and restarted (matches `control` and `watch`).
    pub controllable: bool,
    /// Counts as a failure for the traffic light.
    pub failed: bool,
}

impl UnitState {
    /// Spec §6: failed when systemd says so, or when the unit's `Result` is not `success`
    /// (a service whose main process exited non-zero has `Result=exit-code`).
    pub fn compute_failed(active_state: &str, result: Option<&str>) -> bool {
        active_state == "failed" || result.is_some_and(|r| r != "success")
    }
}

/// `GET /api/v1/fleet`: this machine plus its peers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fleet {
    pub machines: Vec<FleetEntry>,
    /// What is wrong in the fleet, judged once by the answering agent (0.3 and later).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
}

/// One reason the fleet is not all well. `key` names the thing, so a repeat is recognised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub key: String,
    pub severity: Severity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Pages a person: something failed.
    Danger,
    /// Shown, never paged.
    Warning,
}

/// One machine of the fleet as the answering agent saw it. The answering machine comes first,
/// then its `peers` in config order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetEntry {
    pub name: String,
    pub url: String,
    /// The peer answered `/api/v1/machine` with a 2xx within the timeout.
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineState>,
    /// Why the peer is unreachable (timeout, connection refused, an HTTP status, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How long the peer took to answer, or to fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

/// One journal entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogLine {
    pub time_usec: u64,
    /// syslog priority, 0 (emerg) to 7 (debug).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub message: String,
    /// Journal cursor, to resume after this line later (`--after-cursor`).
    pub cursor: String,
}

/// `GET /api/v1/units/{unit}/logs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Logs {
    pub unit: String,
    pub lines: Vec<LogLine>,
}

/// What `POST /api/v1/units/{unit}/{action}` does (spec §5). Each queues a systemd job in
/// `replace` mode, as `systemctl start|stop|restart` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitAction {
    Start,
    Stop,
    Restart,
}

impl UnitAction {
    pub fn parse(s: &str) -> Option<UnitAction> {
        match s {
            "start" => Some(UnitAction::Start),
            "stop" => Some(UnitAction::Stop),
            "restart" => Some(UnitAction::Restart),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            UnitAction::Start => "start",
            UnitAction::Stop => "stop",
            UnitAction::Restart => "restart",
        }
    }
}

/// Answer of a unit action: the job systemd queued and, if it finished within a few seconds,
/// how (`done`, `failed`, `canceled`, `timeout`, `dependency`, `skipped`, `invalid`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitActionResult {
    pub unit: String,
    pub action: UnitAction,
    /// systemd's job object path.
    pub job: String,
    /// `None` while the job is still running (a long `oneshot` start, for instance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

/// What one machine's game detection sees, sampled every 2 s on the `detect_on` machine
/// (Windows, spec §9). Produced by the OS backend; judged by `game::is_game`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSignal {
    /// `SHQueryUserNotificationState` is D3D full screen, busy or presentation mode.
    pub busy: bool,
    /// Image name of the foreground window's process, e.g. `cs2.exe`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_exe: Option<String>,
    /// The foreground window covers its monitor (the shell and desktop excluded).
    pub foreground_fullscreen: bool,
}

/// One thing game mode changed, recorded before it is done so `off` undoes exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PauseAction {
    pub kind: PauseKind,
    /// Unit as written in `fleet.toml` (`user:` kept), or the scheduled task's name.
    pub unit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseKind {
    /// Linux: `StopUnit` on an active timer; undone with `StartUnit`.
    StopTimer,
    /// Linux: `FreezeUnit` on a running service; undone with `ThawUnit`.
    Freeze,
    /// Windows: Task Scheduler `Stop` on a running task; undone with `Run`.
    EndTask,
}

/// `on`, `off`, or (the detecting machine) follow detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameModeSetting {
    On,
    Off,
    Auto,
}

/// Body of `POST /api/v1/game-mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameModeRequest {
    pub mode: GameModeSetting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameModeRole {
    /// The `[game_mode].detect_on` machine: decides, and tells its peers.
    Detector,
    /// Pauses when the detector says so, for a lease the detector renews.
    Peer,
}

/// Why game mode is in its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameModeSource {
    /// Detection decided (detector), or nothing has asked (peer).
    Auto,
    /// A person set `on` or `off` on the detector; it holds until set back to `auto`.
    Manual,
    /// The detector's lease (peer).
    Peer,
}

/// `GET /api/v1/game-mode`, and the `game_mode` of `/machine` (spec §5, §9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameModeStatus {
    pub role: GameModeRole,
    /// `on` or `off` (never `auto`).
    pub state: GameModeSetting,
    pub source: GameModeSource,
    /// The `detect_on` machine, so a client can send changes there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detector: Option<String>,
    /// When `state` last changed, ms since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Peer: when the lease ends unless renewed, ms since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_until_ms: Option<u64>,
    /// What this machine paused and will restore.
    pub paused: Vec<PauseAction>,
    /// Pause or restore steps that failed, and peers that did not take the change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// `POST /api/v1/tasks/{task}/{action}` (Windows scheduled tasks in `control`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskAction {
    Run,
    End,
}

impl TaskAction {
    pub fn parse(s: &str) -> Option<TaskAction> {
        match s {
            "run" => Some(TaskAction::Run),
            "end" => Some(TaskAction::End),
            _ => None,
        }
    }
}

/// The answer to a task action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskActionResult {
    pub task: String,
    pub action: TaskAction,
    /// The task's state right after (`running`, `ready`, ...).
    pub state: String,
}

/// One window and what the rules say about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowEntry {
    #[serde(flatten)]
    pub window: crate::windows::WindowInfo,
    /// 1-based monitor the window is on, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<u32>,
    /// The rule that matches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
}

/// `GET /api/v1/windows`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowsReport {
    /// `x11`, `kwin`, `winvd`, `documented` (read-only desktops).
    pub backend: String,
    /// Virtual desktops, when the backend can count them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktops: Option<u32>,
    pub windows: Vec<WindowEntry>,
}

/// `POST /api/v1/windows/apply`: what one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyReport {
    pub backend: String,
    /// One line per change: `<rule>: <what>`.
    pub changes: Vec<String>,
    /// Matching windows left alone because they had the focus.
    pub skipped_active: usize,
    pub errors: Vec<String>,
}

/// Error body of every non-2xx answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}
