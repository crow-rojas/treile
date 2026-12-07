// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! The agent's HTTP API (spec §5) on its two listeners (spec §10).
//!
//! - Local: `127.0.0.1:<port>`, read-only routes, no identity; `Host` must be the loopback
//!   address and port and `Origin`, when present, loopback too (DNS rebinding, D7).
//! - Tailnet: what `tailscale serve` proxies to (a root-only Unix socket on Linux); `Host` must be
//!   this machine's serve host name and `Tailscale-User-Login` must be in `[auth].allow`.
//!
//! Both serve the same read routes; mutation routes (`POST /api/v1/units/{unit}/{action}`) are on
//! the tailnet router only, so the loopback listener cannot change anything.
//! `GET /api/v1/fleet` fans out to the peers' tailnet URLs on either listener (spec §5).

mod guard;
mod page;

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use serde::Deserialize;
use treile_core::allowlist::{Allowlist, UnitRef};
use treile_core::api::{
    ApiError, Fleet, FleetEntry, Health, Logs, MachineState, TaskAction, UnitAction,
};
use treile_core::backend::{Backend, ControlError, LogsError};
use treile_core::config::Os;

#[cfg(all(test, unix))]
pub use guard::LOGIN_HEADER;
pub use guard::{LocalGuard, TailnetGuard};

use crate::metrics::Collector;
use crate::peers::{Peer, PeerClient};

/// Default and maximum `lines` of a log request (spec §5).
const DEFAULT_LINES: u32 = 200;
const MAX_LINES: u32 = 2000;

/// What every handler needs.
pub struct App<B> {
    pub backend: B,
    pub name: String,
    pub os: Os,
    pub url: String,
    pub allow: Allowlist,
    pub metrics: Collector,
    /// `[machines.<me>].peers` with their URLs.
    pub peers: Vec<Peer>,
    pub peer_client: PeerClient,
    /// `[machines.<me>.tasks]`: Windows scheduled tasks by exact name.
    pub tasks: Option<treile_core::config::Tasks>,
    /// Game mode, when this machine takes part (spec §9).
    pub game: Option<Arc<crate::game::Game>>,
    /// sha256 of the parsed fleet.toml: every machine should report the same.
    pub config_sha256: String,
    /// `[machines.<me>.checks]`.
    pub checks: Option<treile_core::config::Checks>,
    /// Machines of the file with `always_on`: unreachable is a danger (spec §4).
    pub always_on: Vec<String>,
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

/// sha256 of the parsed config, so comments and formatting don't count as a difference.
pub fn config_sha256(fleet: &treile_core::config::Fleet) -> String {
    use sha2::{Digest, Sha256};
    let json = serde_json::to_vec(fleet).expect("the config serializes");
    Sha256::digest(json)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

fn read_routes<B: Backend>() -> Router<Arc<App<B>>> {
    Router::new()
        .route("/", get(page::index))
        .route("/favicon.svg", get(page::favicon))
        .route("/apple-touch-icon.png", get(page::touch_icon))
        .route("/api/v1/health", get(health::<B>))
        .route("/api/v1/machine", get(machine::<B>))
        .route("/api/v1/fleet", get(fleet::<B>))
        .route("/api/v1/units/{unit}/logs", get(logs::<B>))
        .route("/api/v1/windows", get(windows::<B>))
        .route("/api/v1/game-mode", get(game_mode::<B>))
        .fallback(not_found)
}

/// The loopback listener's router: read-only, plus `POST /mcp` for coding agents (spec D7).
pub fn local_router<B: Backend>(app: Arc<App<B>>, guard: LocalGuard) -> Router {
    read_routes::<B>()
        .route_service("/mcp", mcp_service(app.clone()))
        .layer(middleware::from_fn_with_state(
            Arc::new(guard),
            guard::local,
        ))
        .with_state(app)
}

/// The tailnet listener's router.
pub fn tailnet_router<B: Backend>(app: Arc<App<B>>, guard: TailnetGuard) -> Router {
    read_routes::<B>()
        .route("/api/v1/units/{unit}/{action}", post(control::<B>))
        .route("/api/v1/tasks/{task}/{action}", post(task_action::<B>))
        .route("/api/v1/windows/apply", post(apply_windows::<B>))
        .route("/api/v1/game-mode", post(set_game_mode::<B>))
        .layer(middleware::from_fn_with_state(
            Arc::new(guard),
            guard::tailnet,
        ))
        .with_state(app)
}

/// Serves the MCP tools over streamable HTTP, reading this agent in-process. rmcp's own
/// `Host` check (loopback only) stays on; the listener's guard has already checked `Host` and
/// `Origin` before a request gets here.
fn mcp_service<B: Backend>(
    app: Arc<App<B>>,
) -> rmcp::transport::streamable_http_server::StreamableHttpService<
    crate::mcp::TreileMcp,
    rmcp::transport::streamable_http_server::session::local::LocalSessionManager,
> {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    let source: Arc<dyn crate::mcp::Source> = Arc::new(AppSource(app));
    StreamableHttpService::new(
        move || crate::mcp::TreileMcp::new(source.clone()).map_err(std::io::Error::other),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    )
}

/// The MCP tools' view of this agent.
struct AppSource<B>(Arc<App<B>>);

impl<B: Backend> crate::mcp::Source for AppSource<B> {
    fn fleet(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Fleet, String>> + Send + '_>>
    {
        Box::pin(async move { Ok(fleet_answer(&self.0).await) })
    }

    fn local_logs<'a>(
        &'a self,
        unit: &'a str,
        lines: u32,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Logs, String>> + Send + 'a>>
    {
        Box::pin(async move {
            logs_answer(&self.0, unit, lines)
                .await
                .map_err(|(_, message)| format!("{unit}: {message}"))
        })
    }
}

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ApiError {
            error: message.into(),
        }),
    )
        .into_response()
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "no such route")
}

async fn health<B: Backend>(State(app): State<Arc<App<B>>>) -> Json<Health> {
    Json(Health {
        version: version(),
        machine: app.name.clone(),
        backends: app.backend.health().await,
    })
}

async fn machine_state<B: Backend>(app: &App<B>) -> MachineState {
    let game_mode = match &app.game {
        Some(g) => Some(g.status().await),
        None => None,
    };
    let game_on = game_mode
        .as_ref()
        .is_some_and(|g| g.state == treile_core::api::GameModeSetting::On);
    let checks = async {
        match app.checks.clone() {
            Some(c) => Some(crate::checks::read(c, game_on).await),
            None => None,
        }
    };
    let (report, metrics, containers, checks) = tokio::join!(
        app.backend.units(),
        app.metrics.read(),
        app.backend.containers(),
        checks
    );
    let mut errors = report.errors;
    let containers = match containers {
        None => None,
        Some(Ok(c)) => Some(c),
        Some(Err(e)) => {
            errors.push(e);
            None
        }
    };
    let checks = match checks {
        None => Vec::new(),
        Some(Ok(c)) => c,
        Some(Err(e)) => {
            errors.push(e);
            Vec::new()
        }
    };
    MachineState {
        name: app.name.clone(),
        os: app.os,
        version: version(),
        units: report.units,
        metrics,
        containers,
        game_mode,
        checks,
        errors,
        config_sha256: Some(app.config_sha256.clone()),
    }
}

async fn machine<B: Backend>(State(app): State<Arc<App<B>>>) -> Json<MachineState> {
    Json(machine_state(&app).await)
}

/// This machine first, then each peer's `/api/v1/machine`, all read at once (spec §5).
async fn fleet<B: Backend>(State(app): State<Arc<App<B>>>) -> Json<Fleet> {
    Json(fleet_answer(&app).await)
}

/// The `/api/v1/fleet` answer; also what the MCP tools read (plan task 9).
pub(crate) async fn fleet_answer<B: Backend>(app: &App<B>) -> Fleet {
    let (me, peers) = tokio::join!(machine_state(app), app.peer_client.fetch_all(&app.peers));
    let me = FleetEntry {
        name: app.name.clone(),
        url: app.url.clone(),
        reachable: true,
        machine: Some(me),
        error: None,
        latency_ms: None,
    };
    let mut machines = Vec::with_capacity(1 + peers.len());
    machines.push(me);
    machines.extend(peers.into_iter().map(|mut entry| {
        if let Some(m) = entry.machine.as_mut()
            && let Some(theirs) = &m.config_sha256
            && *theirs != app.config_sha256
        {
            m.errors.push(format!(
                "its fleet.toml differs from {}'s (sha256 {} vs {}): copy the master to every machine",
                app.name,
                short(theirs),
                short(&app.config_sha256)
            ));
        }
        entry
    }));
    let mut fleet = Fleet {
        machines,
        problems: Vec::new(),
    };
    fleet.problems = treile_core::problems::assess(&fleet, &app.always_on, now_usec());
    fleet
}

fn now_usec() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

#[derive(Deserialize)]
struct LogsQuery {
    lines: Option<u32>,
}

async fn logs<B: Backend>(
    State(app): State<Arc<App<B>>>,
    Path(unit): Path<String>,
    Query(q): Query<LogsQuery>,
) -> Response {
    match logs_answer(&app, &unit, q.lines.unwrap_or(DEFAULT_LINES)).await {
        Ok(logs) => Json(logs).into_response(),
        Err((status, message)) => error(status, message),
    }
}

/// A watched unit's journal lines; also what the MCP `unit_logs` tool reads (plan task 9).
pub(crate) async fn logs_answer<B: Backend>(
    app: &App<B>,
    unit: &str,
    lines: u32,
) -> Result<Logs, (StatusCode, String)> {
    // A name outside `watch` is 404, and never reaches the backend (spec §5).
    let Some(unit_ref) = UnitRef::parse(unit).filter(|u| app.allow.is_watched(u)) else {
        return Err((StatusCode::NOT_FOUND, "no such unit".into()));
    };
    match app.backend.logs(&unit_ref, lines.clamp(1, MAX_LINES)).await {
        Ok(lines) => Ok(Logs {
            unit: unit_ref.to_string(),
            lines,
        }),
        Err(LogsError::Unavailable(e)) => Err((StatusCode::SERVICE_UNAVAILABLE, e)),
        Err(LogsError::Failed(e)) => {
            tracing::warn!(unit = %unit_ref, "log read failed: {e}");
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "reading the journal failed".into(),
            ))
        }
    }
}

/// `POST /api/v1/units/{unit}/{start,stop,restart}` (spec §5): units outside `watch` are 404
/// like everywhere else, watched units outside `control` 403; every call that passes the
/// allowlist is logged with the caller's Tailscale login.
async fn control<B: Backend>(
    State(app): State<Arc<App<B>>>,
    Path((unit, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(unit_ref) = UnitRef::parse(&unit).filter(|u| app.allow.is_watched(u)) else {
        return error(StatusCode::NOT_FOUND, "no such unit");
    };
    let Some(action) = UnitAction::parse(&action) else {
        return error(StatusCode::NOT_FOUND, "no such route");
    };
    // The tailnet guard already required an allowed login.
    let login = headers
        .get(guard::LOGIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("?");
    if !app.allow.is_controlled(&unit_ref) {
        tracing::warn!(%login, unit = %unit_ref, action = action.as_str(), "refused: not in control");
        return error(StatusCode::FORBIDDEN, "unit is not in control");
    }
    tracing::info!(%login, unit = %unit_ref, action = action.as_str(), "unit action");
    match app.backend.control(&unit_ref, action).await {
        Ok(result) => {
            tracing::info!(%login, unit = %unit_ref, action = action.as_str(), job = result.job, result = ?result.result, "unit action queued");
            Json(result).into_response()
        }
        Err(ControlError::Unavailable(e)) => error(StatusCode::SERVICE_UNAVAILABLE, e),
        Err(ControlError::Denied(e)) => {
            tracing::warn!(%login, unit = %unit_ref, action = action.as_str(), "systemd refused: {e}");
            error(StatusCode::FORBIDDEN, format!("systemd refused: {e}"))
        }
        Err(ControlError::Failed(e)) => {
            tracing::warn!(%login, unit = %unit_ref, action = action.as_str(), "failed: {e}");
            error(StatusCode::BAD_GATEWAY, e)
        }
    }
}

/// Windows and the rule each matches (plan tasks 7 and 10).
async fn windows<B: Backend>(State(app): State<Arc<App<B>>>) -> Response {
    match app.backend.windows().await {
        None => error(StatusCode::NOT_FOUND, "this machine has no window rules"),
        Some(Ok(report)) => Json(report).into_response(),
        Some(Err(e)) => error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

/// Runs the window rules now (tailnet only).
async fn apply_windows<B: Backend>(State(app): State<Arc<App<B>>>, headers: HeaderMap) -> Response {
    let login = login(&headers);
    match app.backend.apply_windows().await {
        None => error(StatusCode::NOT_FOUND, "this machine has no window rules"),
        Some(Ok(report)) => {
            tracing::info!(%login, changes = report.changes.len(), "window rules applied on request");
            Json(report).into_response()
        }
        Some(Err(e)) => error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

/// Runs or ends a Windows scheduled task (tailnet only): the exact name must be in both
/// `[tasks].watch` and `[tasks].control` (spec §4: task names are exact).
async fn task_action<B: Backend>(
    State(app): State<Arc<App<B>>>,
    Path((task, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let tasks = app.tasks.as_ref();
    if !tasks.is_some_and(|t| t.watch.contains(&task)) {
        return error(StatusCode::NOT_FOUND, "no such task");
    }
    let Some(action) = TaskAction::parse(&action) else {
        return error(StatusCode::NOT_FOUND, "no such route");
    };
    let login = login(&headers);
    if !tasks.is_some_and(|t| t.control.contains(&task)) {
        tracing::warn!(%login, %task, ?action, "refused: task not in control");
        return error(StatusCode::FORBIDDEN, "task is not in control");
    }
    tracing::info!(%login, %task, ?action, "task action");
    match app.backend.task_action(&task, action).await {
        Ok(result) => Json(result).into_response(),
        Err(ControlError::Unavailable(e)) => error(StatusCode::SERVICE_UNAVAILABLE, e),
        Err(ControlError::Denied(e)) => error(StatusCode::FORBIDDEN, e),
        Err(ControlError::Failed(e)) => {
            tracing::warn!(%login, %task, ?action, "failed: {e}");
            error(StatusCode::BAD_GATEWAY, e)
        }
    }
}

/// The caller's login; the tailnet guard already required an allowed one.
fn login(headers: &HeaderMap) -> String {
    headers
        .get(guard::LOGIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("?")
        .to_owned()
}

/// `GET /api/v1/game-mode`: 404 on a machine that takes no part.
async fn game_mode<B: Backend>(State(app): State<Arc<App<B>>>) -> Response {
    match &app.game {
        Some(g) => Json(g.status().await).into_response(),
        None => error(StatusCode::NOT_FOUND, "game mode is not configured here"),
    }
}

/// `POST /api/v1/game-mode {"mode": "on"|"off"|"auto"}` (tailnet only), logged with the login.
async fn set_game_mode<B: Backend>(
    State(app): State<Arc<App<B>>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(game) = &app.game else {
        return error(StatusCode::NOT_FOUND, "game mode is not configured here");
    };
    let Ok(req) = serde_json::from_slice::<treile_core::api::GameModeRequest>(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            r#"expected {"mode": "on" | "off" | "auto"}"#,
        );
    };
    let login = login(&headers);
    tracing::info!(%login, mode = ?req.mode, "game mode request");
    Json(game.request(&app.backend, req.mode).await).into_response()
}

#[cfg(test)]
mod tests;
